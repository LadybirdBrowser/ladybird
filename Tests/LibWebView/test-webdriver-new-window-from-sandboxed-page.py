#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import http.server
import importlib
import subprocess
import sys
import threading

webdriver = importlib.import_module("test-webdriver-delete-session")


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Security-Policy", "sandbox")
        self.end_headers()
        self.wfile.write(b"<!doctype html><title>Sandboxed</title>")

    def log_message(self, format, *args):
        pass


def run_test(webdriver_binary):
    server = webdriver.LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session = webdriver.create_session(port)

        def command(method, path, body=None, expected_status=200):
            status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
            assert status == expected_status, raw
            return payload["value"]

        # A page sandboxed without allow-popups cannot open a window.
        command("POST", "url", {"url": f"http://127.0.0.1:{server.server_port}/"})
        error = command("POST", "window/new", {"type": "tab"}, expected_status=500)
        assert error["error"] == "unsupported operation", error

        # The page is still there.
        assert command("GET", "title") == "Sandboxed"

        webdriver.request(port, "DELETE", f"/session/{session}")
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    run_test(sys.argv[1])
