#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#
"""Reads a record of an IndexedDB database through the DevTools server, which shows the record's value as its JSON
serialization."""

import argparse
import http.server
import json
import socket
import subprocess
import tempfile
import threading
import time

PAGE = """<!DOCTYPE html>
<script>
const request = indexedDB.open("fixtures", 1);
request.onupgradeneeded = () => request.result.createObjectStore("people");
request.onsuccess = () => {
    const transaction = request.result.transaction("people", "readwrite");
    transaction.objectStore("people").put({ text: "a\\r\\n\\"\u00e9\u2028", number: 1.5, list: [1, null, true] }, "key");
};
</script>
""".encode()

# The JSON serialization of the record's value, as JSON.stringify() makes it.
EXPECTED_VALUE = '{"text":"a\\r\\n\\"\u00e9\u2028","number":1.5,"list":[1,null,true]}'


class PageHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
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


def indexed_database_actor(packet):
    if packet.get("type") != "resources-available-array":
        return None
    for kind, entries in packet.get("array", []):
        if kind == "indexed-db" and entries:
            return entries[0]["actor"]
    return None


def run_test(browser_binary):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), PageHandler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    devtools_port = free_port()
    host = f"http://127.0.0.1:{server.server_port}"
    with tempfile.TemporaryDirectory() as profile, tempfile.TemporaryFile(mode="w+") as log:
        browser = subprocess.Popen(
            [
                browser_binary,
                "--profile-path",
                profile,
                "--headless=manual",
                f"--devtools={devtools_port}",
                f"{host}/",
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
            connection.send({"to": watcher, "type": "watchResources", "resourceTypes": ["indexed-db"]})
            actor = None
            while actor is None:
                actor = indexed_database_actor(connection.receive())

            # The page writes the record once it has loaded, so the store is read until it holds the record.
            names = [json.dumps(["fixtures (default)", "people"])]
            deadline = time.monotonic() + 30
            while True:
                connection.send({"to": actor, "type": "getStoreObjects", "host": host, "names": names, "options": {}})
                # The actor also sends notifications, which unlike the reply have a type.
                response = connection.wait_for(lambda packet: packet.get("from") == actor and "type" not in packet)
                records = response.get("data") or []
                if records:
                    break
                if time.monotonic() > deadline:
                    raise RuntimeError(f"The store never held the record: {response}")
                time.sleep(0.1)

            values = [record.get("value") for record in records]
            if values != [EXPECTED_VALUE]:
                raise RuntimeError(f"The store's records have the values {values}, not [{EXPECTED_VALUE}]")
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
