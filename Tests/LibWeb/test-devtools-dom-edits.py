#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
"""Asks the DevTools server for edits that the DOM of the page does not allow, which the page has to survive."""

import argparse
import http.server
import subprocess
import tempfile
import threading
import time

from devtools import Connection
from devtools import wait_for_port

PAGE = b"""<html xmlns="http://www.w3.org/1999/xhtml"><head><title>XML</title></head><body>
<section id="outer"><p id="inner">Text</p></section><div id="comment"></div>
<script>document.getElementById("comment").append(document.createComment("a--b"));</script>
</body></html>"""


class PageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/xhtml+xml; charset=utf-8")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, format, *args):
        pass


def check_edits(connection, url):
    def request(actor, type, **arguments):
        connection.send({"to": actor, "type": type, **arguments})
        # Events come from the same actors, and unlike replies to these requests they have a type.
        return connection.wait_for(lambda packet: packet.get("from") == actor and "type" not in packet)

    tab = request("root", "listTabs")["tabs"][0]["actor"]
    watcher = request(tab, "getWatcher")["actor"]
    connection.send({"to": watcher, "type": "watchTargets", "targetType": "frame"})

    # The tab can have another document before the page.
    def is_page(packet):
        return packet.get("type") == "target-available-form" and packet["target"]["url"] == url

    target = connection.wait_for(is_page)["target"]
    walker = request(target["inspectorActor"], "getWalker")["walker"]
    document = walker["root"]["actor"]
    walker = walker["actor"]

    def find(selector):
        # The page may still be loading.
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            reply = request(walker, "querySelector", node=document, selector=selector)
            if reply.get("node"):
                return reply["node"]["actor"]
            time.sleep(0.1)
        raise RuntimeError(f"The page never had {selector}")

    def expect(reply, is_error):
        if ("error" in reply) != is_error:
            raise RuntimeError(f"Unexpected reply: {reply}")
        return reply

    outer, inner, comment = find("#outer"), find("#inner"), find("#comment")
    # This is not well-formed XML.
    expect(request(walker, "setOuterHTML", node=inner, value="<p>Text<br></p>"), True)
    # A node cannot be in itself, and not before one that is no child of its parent.
    expect(request(walker, "insertBefore", node=outer, parent=inner), True)
    expect(request(walker, "insertBefore", node=inner, parent=comment, sibling=outer), True)
    # No well-formed XML stands for this comment.
    request(walker, "outerHTML", node=comment)
    request(walker, "innerHTML", node=comment)

    reply = expect(request(walker, "outerHTML", node=outer), False)
    if ">Text</p></section>" not in reply["value"]:
        raise RuntimeError(f"The page changed: {reply}")


def run_test(browser_binary):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    with tempfile.TemporaryDirectory() as profile, tempfile.TemporaryFile(mode="w+") as log:
        browser = subprocess.Popen(
            [
                browser_binary,
                "--profile-path",
                profile,
                "--headless=manual",
                "--devtools=0",
                url,
            ],
            stdout=log,
            stderr=log,
        )
        try:
            connection = Connection(wait_for_port(browser, log), timeout=30)
            connection.receive()
            check_edits(connection, url)
            if browser.poll() is not None:
                raise RuntimeError(f"The browser exited with status {browser.returncode}")
        except Exception:
            log.seek(0)
            print(log.read())
            raise
        finally:
            browser.terminate()
            try:
                browser.wait(timeout=5)
            except subprocess.TimeoutExpired:
                browser.kill()
                browser.wait()
            server.shutdown()
            server.server_close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("browser_binary")
    args = parser.parse_args()
    run_test(args.browser_binary)


if __name__ == "__main__":
    main()
