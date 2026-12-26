#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import subprocess
import sys
import threading

from http.server import BaseHTTPRequestHandler
from http.server import ThreadingHTTPServer

PAGES = {
    "/page": "<!doctype html>The page",
    "/replace-state": "<!doctype html><script>history.replaceState(null, '', '/other')</script>The page",
}


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/page")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        body = PAGES.get(self.path, "").encode()
        self.send_response(200 if body else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def text_of(url):
    command = [sys.argv[1], "--temporary-profile", "--headless=text", url]
    return subprocess.check_output(command, timeout=60, text=True).strip()


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"http://127.0.0.1:{server.server_port}"
        for path in ("/page", "/page#fragment", "/redirect", "/replace-state"):
            text = text_of(origin + path)
            assert text == "The page", (path, text)
        assert text_of("about:blank") == ""
        server.shutdown()
    print("PASS: headless mode prints a page whose URL isn't the requested one")
