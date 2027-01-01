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

webdriver = importlib.import_module("test-webdriver-delete-session")
BiDiConnection = importlib.import_module("test-webdriver-bidi").BiDiConnection

# The browser applies the new entry with the help of the page, which is busy by then. Presses on Back wait for that.
CHANGE_THE_HISTORY_AND_STAY_BUSY = """
setTimeout(() => {
    history.replaceState(null, "", "/busy");
    const end = performance.now() + 30000;
    while (performance.now() < end) {}
});
"""


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(f"<!doctype html><link rel=icon href=data:,>{self.path}".encode())


def check_recovery(port, site, deltas, expected_index):
    def command(method, path, body=None):
        status, payload, response = webdriver.request(port, method, path, body)
        assert status == 200, response
        return payload["value"]

    def execute(script):
        _, payload, _ = webdriver.request(port, "POST", root + "/execute/sync", {"script": script, "args": []})
        return payload["value"]

    def visited_paths_and_index():
        history = command("GET", root + "/ladybird/session-history")["ui"]
        return [entry["url"][len(site) :] for entry in history["entries"]], history["currentUsedStepIndex"]

    def visited_paths_and_index_and_text():
        # A script can't run while the browser brings a page back.
        return (*visited_paths_and_index(), execute("return document.body?.innerText"))

    def wait_until(get_state, expected):
        deadline = time.monotonic() + webdriver.EVENT_TIMEOUT_SECONDS
        while (state := get_state()) != expected:
            if time.monotonic() >= deadline:
                raise AssertionError(f"{deltas}: expected {expected}, got {state}")
            time.sleep(0.05)

    capabilities = {"ladybird:headless": True, "ladybird:enableTestHooks": True, "webSocketUrl": True}
    session = command("POST", "/session", {"capabilities": {"alwaysMatch": capabilities}})
    root = "/session/" + session["sessionId"]
    for path in ("/first", "/second", "/third"):
        command("POST", root + "/url", {"url": site + path})
    context = command("GET", root + "/window")
    page_process = execute("return internals.webContentProcessId()")
    visited = ["/first", "/second", "/busy"]

    with contextlib.closing(BiDiConnection(session["capabilities"]["webSocketUrl"])) as bidi:
        execute(CHANGE_THE_HISTORY_AND_STAY_BUSY)
        wait_until(visited_paths_and_index, (visited, 2))
        for delta in deltas:
            bidi.send("browsingContext.traverseHistory", {"context": context, "delta": delta})
        # WebDriver answers the first one once it has passed the presses on, and the browser the second once it has them.
        bidi.command("session.status", {})
        assert visited_paths_and_index() == (visited, 2)
        os.kill(page_process, signal.SIGKILL)
        wait_until(visited_paths_and_index_and_text, (visited, expected_index, visited[expected_index]))

    command("DELETE", root)


def run_test(webdriver_binary):
    server = webdriver.LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    site = f"http://localhost:{server.server_port}"

    with tempfile.TemporaryDirectory(prefix="ladybird-back-press-across-a-crash-") as profile:
        process, port = webdriver.launch_webdriver(
            webdriver_binary, "--headless", "--expose-internals-object", f"--profile-path={profile}"
        )
        try:
            check_recovery(port, site, [-1], 1)
            check_recovery(port, site, [-1, -1], 0)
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
