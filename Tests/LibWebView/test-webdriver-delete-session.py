#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import concurrent.futures
import http.client
import http.server
import json
import os
import socket
import socketserver
import subprocess
import sys
import threading
import time

EVENT_TIMEOUT_SECONDS = 30
WEBDRIVER_REQUEST_TIMEOUT_SECONDS = 60


class LocalHTTPServer(http.server.ThreadingHTTPServer):
    # HTTPServer names itself after a reverse DNS lookup of its address, which takes 35 seconds on the macOS runners.
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        host, self.server_port = self.server_address[:2]
        self.server_name = str(host)


def unused_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def launch_webdriver(webdriver_binary, *arguments, output=None, gpu_painting=False, **popen_arguments):
    # A free port picked here could be taken by another test first, so WebDriver picks one and reports it.
    command = [webdriver_binary, *arguments, "-l", "127.0.0.1", "-p", "0"]
    # The tests run side by side, and the GPU of a CI machine can report a hang to every Compositor that paints on it
    # when many browsers start at once. A Compositor that loses its GPU exits, and a test that isn't about that fails.
    if not gpu_painting:
        command.append("--force-cpu-painting")
    if output is None:
        process = subprocess.Popen(command, stdout=subprocess.PIPE, bufsize=0, **popen_arguments)
        assert process.stdout is not None
        listening = process.stdout.readline()
        os.write(sys.stdout.fileno(), listening)
    else:
        process = subprocess.Popen(command, stdout=output, **popen_arguments)
        listening = wait_for_listening_line(process, output)
    if not listening.startswith(b"Listening on "):
        process.kill()
        process.wait()
        raise RuntimeError(f"WebDriver did not report its port: {listening!r}")
    if output is None:
        threading.Thread(target=forward_output, args=(process.stdout,), daemon=True).start()
    return process, int(listening.rsplit(b":", 1)[1])


def wait_for_listening_line(process, output):
    deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
    while True:
        written = os.pread(output.fileno(), 65536, 0)
        for line in written.splitlines(keepends=True):
            if line.startswith(b"Listening on ") and line.endswith(b"\n"):
                return line
        if process.poll() is not None or time.monotonic() >= deadline:
            return written
        time.sleep(0.05)


def forward_output(stream):
    # Unbuffered I/O takes no locks, so a browser still holding the pipe can't block Python's exit.
    while output := stream.read(65536):
        os.write(sys.stdout.fileno(), output)


def request(webdriver_port, method, path, body=None):
    encoded_body = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json"} if body is not None else {}
    connection = http.client.HTTPConnection("127.0.0.1", webdriver_port, timeout=WEBDRIVER_REQUEST_TIMEOUT_SECONDS)
    try:
        connection.request(method, path, encoded_body, headers)
        response = connection.getresponse()
        response_body = response.read().decode()
    finally:
        connection.close()

    payload = json.loads(response_body) if response_body else {}
    return response.status, payload, response_body


def create_session(webdriver_port):
    status, payload, response_body = request(
        webdriver_port,
        "POST",
        "/session",
        {"capabilities": {"alwaysMatch": {"ladybird:headless": True}}},
    )
    value = payload.get("value")
    session_id = value.get("sessionId") if isinstance(value, dict) else None
    if status != 200 or not session_id:
        raise AssertionError(f"New Session failed with HTTP {status}: {response_body}")
    return session_id


def wait_for_compositor(webdriver_port, session_id):
    # The Compositor takes a screenshot, so once one succeeds, the Compositor is done starting up and waiting in its
    # event loop. A signal sent while it's still starting can land in a system library built without frame pointers,
    # which leaves the report with a single frame. Until then, taking a screenshot fails with "unable to capture screen".
    deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
    while True:
        status, _, response_body = request(webdriver_port, "GET", f"/session/{session_id}/screenshot")
        if status == 200:
            return
        assert "unable to capture screen" in response_body, response_body
        if time.monotonic() >= deadline:
            raise AssertionError("The Compositor never took a screenshot")
        time.sleep(0.05)


def run_test(webdriver_binary):
    webdriver, webdriver_port = launch_webdriver(webdriver_binary, "--headless")
    try:
        session_id = create_session(webdriver_port)

        expected_responses = (
            (200, {"value": None}),
            (
                404,
                {
                    "value": {
                        "error": "invalid session id",
                        "message": "Invalid session id",
                        "stacktrace": "",
                    }
                },
            ),
        )
        for attempt, (expected_status, expected_payload) in enumerate(expected_responses, start=1):
            status, payload, response_body = request(webdriver_port, "DELETE", f"/session/{session_id}")
            if status != expected_status or payload != expected_payload:
                raise AssertionError(f"Delete Session attempt {attempt} failed with HTTP {status}: {response_body}")

        session_id = create_session(webdriver_port)
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as executor:
            pending_script = executor.submit(
                request,
                webdriver_port,
                "POST",
                f"/session/{session_id}/execute/async",
                {
                    "script": "setTimeout(arguments[0], 2000);",
                    "args": [],
                },
            )
            time.sleep(0.25)
            pending_deletes = [
                executor.submit(request, webdriver_port, "DELETE", f"/session/{session_id}") for _ in range(2)
            ]

            status, payload, response_body = pending_script.result()
            if status != 200 or payload != {"value": None}:
                raise AssertionError(f"Execute Async Script failed with HTTP {status}: {response_body}")

            delete_responses = [pending_delete.result() for pending_delete in pending_deletes]

        if sorted(status for status, _, _ in delete_responses) != [200, 404]:
            raise AssertionError(f"Queued Delete Session requests returned unexpected responses: {delete_responses}")

        for status, payload, response_body in delete_responses:
            expected_payload = dict(expected_responses)[status]
            if payload != expected_payload:
                raise AssertionError(f"Queued Delete Session failed with HTTP {status}: {response_body}")
    finally:
        webdriver.terminate()
        try:
            webdriver.wait(timeout=5)
        except subprocess.TimeoutExpired:
            webdriver.kill()
            webdriver.wait()

    if webdriver.returncode not in (0, -15):
        raise RuntimeError(f"WebDriver exited with status {webdriver.returncode}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    args = parser.parse_args()

    run_test(args.webdriver_binary)


if __name__ == "__main__":
    main()
