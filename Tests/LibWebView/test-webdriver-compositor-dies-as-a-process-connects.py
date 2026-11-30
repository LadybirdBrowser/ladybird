#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# A navigation to another site launches a process for the new document and connects it to the Compositor. When the
# Compositor dies during that connection, the navigation still has to finish: the browser connects the process to the
# Compositor it launches next.

import argparse
import http.server
import importlib
import os
import signal
import subprocess
import tempfile
import threading
import time

from pathlib import Path

webdriver_helpers = importlib.import_module("test-webdriver-delete-session")
compositor_helpers = importlib.import_module("test-webdriver-compositor-reconnect")


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/favicon.ico":
            self.send_error(404)
            return
        body = f"<!doctype html><title>{self.headers['Host'].split(':')[0]}</title>".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def wait_until(condition, failure):
    deadline = time.monotonic() + webdriver_helpers.EVENT_TIMEOUT_SECONDS
    while not condition():
        if time.monotonic() >= deadline:
            raise AssertionError(failure)
        time.sleep(0.05)


def run_test(webdriver_binary):
    server = webdriver_helpers.LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="ladybird-compositor-dies-") as temporary:
        environment = os.environ.copy()
        for variable, directory in (
            ("XDG_DATA_HOME", "data"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_CACHE_HOME", "cache"),
        ):
            environment[variable] = str(Path(temporary) / directory)
        webdriver, port = webdriver_helpers.launch_webdriver(webdriver_binary, "--headless", env=environment)
        compositor = None
        try:
            session = webdriver_helpers.create_session(port)

            def navigate(host, responses):
                url = f"http://{host}:{server.server_port}/"
                responses.append(webdriver_helpers.request(port, "POST", f"/session/{session}/url", {"url": url}))

            responses = []
            navigate("127.0.0.1", responses)
            assert responses[0][0] == 200, responses[0][2]
            webdriver_helpers.wait_for_compositor(port, session)

            compositors = compositor_helpers.descendants_named(webdriver.pid, "ladybird-gpu")
            assert len(compositors) == 1, f"Expected one ladybird-gpu, found {len(compositors)}"
            compositor = compositors[0]
            processes = set(compositor_helpers.descendants_named(webdriver.pid, "ladybird-render"))

            # A stopped Compositor answers nothing, so the browser waits on it from when it starts to connect the
            # new document's process until the Compositor is killed.
            os.kill(compositor, signal.SIGSTOP)
            responses = []
            navigation = threading.Thread(target=navigate, args=("localhost", responses))
            navigation.start()
            wait_until(
                lambda: set(compositor_helpers.descendants_named(webdriver.pid, "ladybird-render")) - processes,
                "No process was launched for the document of the other site",
            )
            os.kill(compositor, signal.SIGKILL)
            compositor = None

            navigation.join()
            assert responses[0][0] == 200, responses[0][2]
            assert compositor_helpers.execute(port, session, "return document.title;") == "localhost"
            compositor_helpers.take_screenshot(port, session)
            webdriver_helpers.request(port, "DELETE", f"/session/{session}")
        finally:
            if compositor is not None:
                os.kill(compositor, signal.SIGKILL)
            webdriver.terminate()
            try:
                webdriver.wait(timeout=5)
            except subprocess.TimeoutExpired:
                webdriver.kill()
                webdriver.wait()
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    args = parser.parse_args()
    run_test(args.webdriver_binary)
