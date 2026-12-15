#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import http.server
import importlib
import os
import subprocess
import sys
import threading

from pathlib import Path

webdriver = importlib.import_module("test-webdriver-delete-session")
click = importlib.import_module("test-webdriver-graphical-pointer-actions").click

PAGE = b"""<!doctype html>
<style>button { position: absolute; left: 0; top: 0; width: 200px; height: 100px; z-index: 1; }</style>
<button>Toggle picture-in-picture</button>
<video id="video" muted preload="auto" src="/movie.webm"></video>
<script>
    const ready = new Promise(resolve => {
        if (video.readyState >= HTMLMediaElement.HAVE_METADATA)
            resolve(true);
        video.onloadedmetadata = () => resolve(true);
        video.onerror = () => resolve(false);
    });

    function nextClick() {
        return new Promise(resolve => {
            document.querySelector("button").onclick = async () => {
                try {
                    if (document.pictureInPictureElement) {
                        await document.exitPictureInPicture();
                        resolve(document.pictureInPictureElement === null ? "closed" : "still open");
                    } else {
                        const pip = await video.requestPictureInPicture();
                        resolve(document.pictureInPictureElement === video && pip.width > 0 && pip.height > 0 ? "open" : "missing");
                    }
                } catch (error) {
                    resolve(String(error));
                }
            };
        });
    }
</script>
"""


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/movie.webm":
            body = (Path(__file__).parents[1] / "LibWeb" / "Assets" / "test-webm.webm").read_bytes()
            content_type = "video/webm"
        elif self.path == "/":
            body = PAGE
            content_type = "text/html"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def main():
    environment = os.environ.copy()
    environment.setdefault("QT_QPA_PLATFORM", "offscreen")
    server = webdriver.LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process, port = webdriver.launch_webdriver(sys.argv[1], env=environment)
    try:
        status, payload, response = webdriver.request(
            port, "POST", "/session", {"capabilities": {"alwaysMatch": {"ladybird:headless": False}}}
        )
        assert status == 200, response
        session = payload["value"]["sessionId"]

        def command(path, body):
            status, payload, response = webdriver.request(port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, response
            return payload["value"]

        command("url", {"url": f"http://127.0.0.1:{server.server_port}/"})
        assert command("execute/async", {"script": "ready.then(arguments[0]);", "args": []})

        # A second window for the same video must receive its own notifications after closing the first.
        for expected in ("open", "closed", "open", "closed"):
            command("execute/sync", {"script": "window.result = nextClick();", "args": []})
            click(port, session)
            result = command("execute/async", {"script": "window.result.then(arguments[0]);", "args": []})
            assert result == expected, result

        status, _, response = webdriver.request(port, "DELETE", f"/session/{session}")
        assert status == 200, response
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
    main()
