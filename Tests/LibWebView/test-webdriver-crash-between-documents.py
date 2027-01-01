#!/usr/bin/env python3
#
# Copyright (c) 2027-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import contextlib
import http.server
import importlib
import os
import signal
import subprocess
import tempfile
import threading
import time
import urllib.parse

from collections.abc import Callable

webdriver = importlib.import_module("test-webdriver-delete-session")
web_content_pids = importlib.import_module("test-message-port-collection").web_content_pids

# The next document is activated once this one is unloaded, which waits for the answer.
LOSE_PROCESS_OF_NEXT_DOCUMENT = """
const loseProcess = () => {
    const request = new XMLHttpRequest();
    request.open("GET", "/unloading?" + internals.webContentProcessId(), false);
    request.send();
};
addEventListener("pagehide", loseProcess, { once: true });
"""


class Handler(http.server.BaseHTTPRequestHandler):
    webdriver_pid = None
    requests = []
    redirects = False
    steps_during_unload: list[Callable[[], object]] = []
    process_is_lost = threading.Event()

    def respond(self, body=""):
        self.requests.append(self.path)
        if self.path == "/redirecting" and Handler.redirects:
            self.send_response(302)
            self.send_header("Location", "/redirected")
        else:
            self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(f"<!doctype html><link rel=icon href=data:,>{self.command} {self.path} {body}".encode())

    def do_GET(self):
        if self.path.startswith("/unloading?"):
            for steps in self.steps_during_unload:
                steps()
            unloading_process = int(self.path.partition("?")[2])
            for process in web_content_pids(self.webdriver_pid):
                # A process of an earlier page can be gone by now.
                if process != unloading_process:
                    with contextlib.suppress(ProcessLookupError):
                        os.kill(process, signal.SIGKILL)
            self.process_is_lost.set()
            self.send_response(204)
            self.end_headers()
            return
        self.respond()

    def do_POST(self):
        self.respond(self.rfile.read(int(self.headers["Content-Length"])).decode())


def check_recovery(port, visited, leave, expected_urls, expected_index, expected_text, asked_for_while_unloading=None):
    def command(method, path, body=None):
        status, payload, response = webdriver.request(port, method, path, body)
        assert status == 200, response
        return payload["value"]

    def wait_for_page(urls, index, text):
        deadline = time.monotonic() + webdriver.EVENT_TIMEOUT_SECONDS
        while True:
            history = command("GET", root + "/ladybird/session-history")["ui"]
            script = {"script": "return document.readyState == 'complete' && document.body.innerText", "args": []}
            # A script can't run while the browser brings the page back.
            _, payload, _ = webdriver.request(port, "POST", root + "/execute/sync", script)
            page = ([entry["url"] for entry in history["entries"]], history["currentUsedStepIndex"], payload["value"])
            if page == (urls, index, text):
                return
            if time.monotonic() >= deadline:
                raise AssertionError(f"{leave}: expected {(urls, index, text)}, got {page}")
            time.sleep(0.05)

    # A load is answered as soon as it has begun. One that is asked for during the unload can't end before the crash.
    capabilities = {"pageLoadStrategy": "none", "ladybird:headless": True, "ladybird:enableTestHooks": True}
    root = "/session/" + command("POST", "/session", {"capabilities": {"alwaysMatch": capabilities}})["sessionId"]
    Handler.redirects = False
    Handler.steps_during_unload.clear()
    for index, url in enumerate(visited):
        command("POST", root + "/url", {"url": url})
        wait_for_page(visited[: index + 1], index, "GET " + urllib.parse.urlsplit(url).path)
    Handler.redirects = True
    if asked_for_while_unloading:
        load = {"url": asked_for_while_unloading}
        Handler.steps_during_unload.append(lambda: command("POST", root + "/ladybird/load-url-from-ui", load))
    Handler.process_is_lost.clear()
    Handler.requests.clear()
    command("POST", root + "/execute/sync", {"script": LOSE_PROCESS_OF_NEXT_DOCUMENT + leave, "args": []})
    assert Handler.process_is_lost.wait(webdriver.EVENT_TIMEOUT_SECONDS), leave
    wait_for_page(expected_urls, expected_index, expected_text)
    requests = Handler.requests.copy()

    # The page that the tab was on is still in its place.
    delta = len(visited) - 1 - expected_index
    command("POST", root + "/ladybird/traverse-history-from-ui", {"delta": delta})
    wait_for_page(expected_urls, expected_index + delta, "GET /leaving")
    command("DELETE", root)
    return requests


def run_test(webdriver_binary):
    server = webdriver.LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    site = f"http://localhost:{server.server_port}"
    other_site = f"http://127.0.0.1:{server.server_port}"
    first, leaving, following = site + "/first", site + "/leaving", other_site + "/next"

    with tempfile.TemporaryDirectory(prefix="ladybird-crash-between-documents-") as profile:
        process, port = webdriver.launch_webdriver(
            webdriver_binary, "--headless", "--expose-internals-object", f"--profile-path={profile}"
        )
        Handler.webdriver_pid = process.pid
        try:
            # The browser brings a page back by itself after a crash here, as a reload does from the crash page.
            check_recovery(
                port, [first, leaving], f"location.href = '{following}'", [first, leaving, following], 2, "GET /next"
            )
            submit = f"""
                const form = document.createElement("form");
                form.method = "POST";
                form.action = "{following}";
                form.innerHTML = "<input name=key value=value>";
                document.body.append(form);
                form.submit();
            """
            check_recovery(port, [first, leaving], submit, [first, leaving, following], 2, "POST /next key=value")
            check_recovery(
                port,
                [other_site + "/first", leaving],
                "history.back()",
                [other_site + "/first", leaving],
                0,
                "GET /first",
            )
            requests = check_recovery(
                port,
                [other_site + "/redirecting", leaving],
                "history.back()",
                [other_site + "/redirected", leaving],
                0,
                "GET /redirected",
            )
            assert requests == ["/redirecting", "/redirected", "/redirected"], requests

            # The user asked for another page before the process was lost, and the tab goes on to that one.
            check_recovery(
                port,
                [first, leaving],
                f"location.href = '{following}'",
                [first, leaving, following, site + "/asked-for"],
                3,
                "GET /asked-for",
                asked_for_while_unloading=site + "/asked-for",
            )
            # There is no document to evaluate this against, so the lost one is brought back.
            check_recovery(
                port,
                [first, leaving],
                f"location.href = '{following}'",
                [first, leaving, following],
                2,
                "GET /next",
                asked_for_while_unloading="javascript:void(0)",
            )
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    run_test(parser.parse_args().webdriver_binary)
