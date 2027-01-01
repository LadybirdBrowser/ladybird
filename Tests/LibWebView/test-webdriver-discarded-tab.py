#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import contextlib
import http.server
import importlib
import os
import queue
import signal
import subprocess
import sys
import tempfile
import threading
import time

from pathlib import Path

webdriver = importlib.import_module("test-webdriver-delete-session")
BiDiConnection = importlib.import_module("test-webdriver-bidi").BiDiConnection
install_extension = importlib.import_module("test-webdriver-user-scripts").install_extension

manifest = {
    "manifest_version": 2,
    "name": "Discard tab",
    "version": "1",
    "browser_specific_settings": {"gecko": {"id": "discard@extensions.tests.ladybird.org"}},
    "permissions": ["tabs", "http://127.0.0.1/*"],
    "background": {"scripts": ["background.js"]},
}

background = """
// The first navigation can finish before the background script starts listening.
const seen = new Set();
async function discard(tab) {
    if (tab.status !== "complete" || !tab.url || new URL(tab.url).pathname !== "/target" || seen.has(tab.id)) return;
    seen.add(tab.id);
    await browser.tabs.create({ active: true, url: "about:blank" });
    await browser.tabs.discard(tab.id);
    const { discarded } = await browser.tabs.get(tab.id);
    await fetch(new URL("/target/" + discarded, tab.url));
}
browser.tabs.onUpdated.addListener((id, change, tab) => discard(tab));
browser.tabs.query({}).then(tabs => tabs.forEach(discard));
"""


class Handler(http.server.BaseHTTPRequestHandler):
    requests = queue.Queue()

    def do_GET(self):
        if self.path.startswith("/target"):
            self.requests.put(self.path)
        if self.path not in ("/target", "/previous"):
            self.send_response(204)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(b"""<!doctype html><script>
            onload = () => document.title = location.hash === "#url" ? location.href : location.hash;
        </script>""")


def check_discarded_tab(port, server):
    def command(method, path, body=None):
        status, payload, response = webdriver.request(port, method, path, body)
        assert status == 200, response
        return payload["value"]

    capabilities = {"ladybird:headless": False, "ladybird:enableTestHooks": True, "webSocketUrl": True}
    session = command("POST", "/session", {"capabilities": {"alwaysMatch": capabilities}})
    root = "/session/" + session["sessionId"]
    url = f"http://127.0.0.1:{server.server_port}/target"

    def discard_target(fragment=""):
        target = command("GET", root + "/window")
        command("POST", root + "/url", {"url": url + fragment})
        assert Handler.requests.get(timeout=10) == "/target"
        assert Handler.requests.get(timeout=10) == "/target/true"
        # The extension has selected a new tab. WebDriver still targets the discarded one.
        assert command("GET", root + "/window") == target
        assert command("GET", root + "/url") == url + fragment
        assert command("GET", root + "/title") == (url + fragment if fragment == "#url" else fragment)
        return target

    with contextlib.closing(BiDiConnection(session["capabilities"]["webSocketUrl"])) as bidi:
        bidi.command("session.subscribe", {"events": ["browsingContext.contextDestroyed"]})
        # An empty document title and a title set to the URL look identical in the tab strip.
        for mode, fragment in (("classic", "#named"), ("default", ""), ("prompt", "#url")):
            target = discard_target(fragment)
            (remaining,) = (handle for handle in command("GET", root + "/window/handles") if handle != target)
            if mode == "classic":
                assert command("DELETE", root + "/window") == [remaining]
            else:
                params = {"context": target}
                if mode == "prompt":
                    params["promptUnload"] = True
                bidi.command("browsingContext.close", params)
            # Classic must see the close as soon as the command returns, even if it went over BiDi.
            handles = command("GET", root + "/window/handles")
            assert handles == [remaining], (mode, target, handles)
            assert bidi.event("browsingContext.contextDestroyed")["context"] == target
            # Closing the tab must not load it again.
            assert Handler.requests.empty()
            command("POST", root + "/window", {"handle": remaining})

        previous = f"http://127.0.0.1:{server.server_port}/previous"
        command("POST", root + "/url", {"url": previous})
        target = discard_target()
        traverse = "browsingContext.traverseHistory"
        response = bidi.response(bidi.send(traverse, {"context": target, "delta": 1}))
        assert response["error"] == "no such history entry", response
        assert command("GET", root + "/url") == url
        bidi.command("session.subscribe", {"events": ["browsingContext.load"], "contexts": [target]})
        bidi.command(traverse, {"context": target, "delta": -1})
        loaded = bidi.event("browsingContext.load")
        # A fresh renderer can first report the initial empty document.
        if loaded["url"] == "about:blank":
            loaded = bidi.event("browsingContext.load")
        assert loaded["url"] == previous, loaded
        assert command("GET", root + "/url") == previous
        # Traversal loads the destination without fetching the discarded document first.
        assert Handler.requests.empty()
        (remaining,) = command("DELETE", root + "/window")
        command("POST", root + "/window", {"handle": remaining})

    # The document is gone, so even a fragment navigation must wait for a fresh load.
    discard_target()
    command("POST", root + "/url", {"url": url + "#restore"})
    assert Handler.requests.get_nowait() == "/target"
    assert command("GET", root + "/title") == "#restore"
    # Navigating within the restored document must not load it again.
    command("POST", root + "/url", {"url": url + "#next"})
    assert Handler.requests.empty()

    def tab_state():
        return command("GET", root + "/ladybird/session-history")["ui"]

    # Nor is there a document after a crash.
    os.kill(tab_state()["webContentProcessID"], signal.SIGKILL)
    deadline = time.monotonic() + webdriver.EVENT_TIMEOUT_SECONDS
    while not tab_state()["crashOverlayActive"]:
        assert time.monotonic() < deadline, "The tab didn't show its crash screen"
        time.sleep(0.05)
    command("POST", root + "/url", {"url": url + "#after-crash"})
    assert Handler.requests.get_nowait() == "/target"
    assert command("GET", root + "/title") == "#after-crash"
    command("DELETE", root)


def main():
    with tempfile.TemporaryDirectory() as profile, webdriver.LocalHTTPServer(("127.0.0.1", 0), Handler) as server:
        with install_extension(Path(profile), manifest) as archive:
            archive.writestr("background.js", background)
        environment = os.environ.copy()
        environment.setdefault("QT_QPA_PLATFORM", "offscreen")
        process, port = webdriver.launch_webdriver(sys.argv[1], "--profile-path", profile, env=environment)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check_discarded_tab(port, server)
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            server.shutdown()


if __name__ == "__main__":
    main()
