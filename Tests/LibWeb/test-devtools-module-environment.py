#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
"""Pauses in a module script through the DevTools server and reads the paused frame's environment, which holds the
module's bindings."""

import argparse
import http.server
import json
import socket
import subprocess
import tempfile
import threading
import time

PAGE = b"""<!DOCTYPE html>
<script type="module">
const secret = 42;
let counter = 1;
setInterval(() => {
    counter++;
    debugger;
}, 100);
</script>
"""


class PageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, format, *args):
        pass


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Connection:
    def __init__(self, port, timeout):
        deadline = time.monotonic() + timeout
        while True:
            try:
                self.socket = socket.create_connection(("127.0.0.1", port), timeout=timeout)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.1)
        self.buffer = b""

    def receive(self):
        while True:
            separator = self.buffer.find(b":")
            if separator != -1:
                length = int(self.buffer[:separator])
                if len(self.buffer) >= separator + 1 + length:
                    packet = self.buffer[separator + 1 : separator + 1 + length]
                    self.buffer = self.buffer[separator + 1 + length :]
                    return json.loads(packet)
            chunk = self.socket.recv(65536)
            if not chunk:
                raise EOFError("the DevTools server closed the connection")
            self.buffer += chunk

    def send(self, packet):
        data = json.dumps(packet).encode()
        self.socket.sendall(str(len(data)).encode() + b":" + data)

    def wait_for(self, predicate):
        while True:
            packet = self.receive()
            if predicate(packet):
                return packet


def paused_frame_actor(packet):
    if packet.get("type") != "resources-available-array":
        return None
    for kind, entries in packet.get("array", []):
        if kind != "thread-state":
            continue
        for entry in entries:
            if entry.get("state") == "paused" and entry.get("frame"):
                return entry["frame"]["actor"]
    return None


def binding_values(environment):
    values = {}
    while environment:
        for name, descriptor in ((environment.get("bindings") or {}).get("variables") or {}).items():
            values.setdefault(name, (descriptor or {}).get("value"))
        environment = environment.get("parent")
    return values


def run_test(browser_binary):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    devtools_port = free_port()
    with tempfile.TemporaryDirectory() as profile, tempfile.TemporaryFile(mode="w+") as log:
        browser = subprocess.Popen(
            [
                browser_binary,
                "--profile-path",
                profile,
                "--headless=manual",
                f"--devtools={devtools_port}",
                f"http://127.0.0.1:{server.server_port}/",
            ],
            stdout=log,
            stderr=log,
        )
        try:
            connection = Connection(devtools_port, timeout=30)
            connection.receive()
            connection.send({"to": "root", "type": "listTabs"})
            tab = connection.wait_for(lambda packet: "tabs" in packet)["tabs"][0]
            connection.send({"to": tab["actor"], "type": "getWatcher"})
            watcher = connection.wait_for(lambda packet: packet.get("from") == tab["actor"])["actor"]
            connection.send({"to": watcher, "type": "watchTargets", "targetType": "frame"})
            # A navigation replaces the target, and its thread actor with it, so each new target's thread gets attached.
            frame = None
            while frame is None:
                packet = connection.receive()
                if packet.get("type") == "target-available-form":
                    connection.send({"to": packet["target"]["threadActor"], "type": "attach"})
                frame = paused_frame_actor(packet)
            connection.send({"to": frame, "type": "getEnvironment"})
            response = connection.wait_for(lambda packet: packet.get("from") == frame)
            values = binding_values(response.get("environment", response))
            if values.get("secret") != 42 or not isinstance(values.get("counter"), int):
                raise RuntimeError(f"The environment of the paused frame lacks the module's bindings: {values}")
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
