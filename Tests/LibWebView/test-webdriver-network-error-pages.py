#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import http.server
import runpy
import subprocess
import tempfile
import threading
import time

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))

EVENT_TIMEOUT_SECONDS = 30
WEB_ELEMENT_IDENTIFIER = "element-6066-11e4-a52e-4f735466cecf"


class PageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"<title>{self.path}</title>".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def start_server(port):
    server = helpers["LocalHTTPServer"](("127.0.0.1", port), PageHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


class Session:
    def __init__(self, port):
        self.port = port
        self.id = helpers["create_session"](port)

    def command(self, method, path, body=None):
        status, payload, raw = helpers["request"](self.port, method, f"/session/{self.id}/{path}", body)
        assert status == 200, raw
        return payload["value"]

    def navigate(self, url):
        self.command("POST", "url", {"url": url})

    def page(self):
        return self.command("POST", "execute/sync", {"script": "return [document.URL, document.title];", "args": []})

    def wait_for_page(self, url, title=None):
        deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
        while True:
            page = self.page()
            if page[0] == url and (title is None or page[1] == title):
                return
            if time.monotonic() >= deadline:
                raise AssertionError(f"Expected {url} {title!r}, the page is {page}")
            time.sleep(0.05)

    def click(self, selector):
        element = self.command("POST", "element", {"using": "css selector", "value": selector})
        self.command("POST", f"element/{element[WEB_ELEMENT_IDENTIFIER]}/click", {})


def check_try_again(session):
    port = helpers["unused_port"]()
    url = f"http://127.0.0.1:{port}/try-again"
    session.navigate(url)
    session.wait_for_page("about:error", f"Can’t reach 127.0.0.1:{port}")
    server = start_server(port)
    try:
        session.click("button[data-url]")
        session.wait_for_page(url, "/try-again")
    finally:
        server.shutdown()
        server.server_close()
    print("PASS: Try again on a network error page loads the page")


def run_test(webdriver_binary):
    with tempfile.TemporaryDirectory() as directory:
        process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", directory)
        try:
            session = Session(port)
            check_try_again(session)
            helpers["request"](port, "DELETE", f"/session/{session.id}")
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    args = parser.parse_args()

    run_test(args.webdriver_binary)


if __name__ == "__main__":
    main()
