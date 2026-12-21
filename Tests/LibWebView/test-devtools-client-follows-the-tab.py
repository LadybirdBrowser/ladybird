#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import http.server
import json
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
wait_for_port = runpy.run_path(str(Path(__file__).parents[1] / "LibWeb" / "devtools.py"))["wait_for_port"]
TIMEOUT_SECONDS = helpers["EVENT_TIMEOUT_SECONDS"]
LocalHTTPServer = helpers["LocalHTTPServer"]


loads_lock = threading.Lock()
loads = {}


def load_count(path):
    with loads_lock:
        return loads.get(path, 0)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/favicon.ico":
            self.send_error(404)
            return
        with loads_lock:
            load = loads.get(self.path, 0) + 1
            loads[self.path] = load
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(f"<!doctype html><title>{self.path}</title><script>window.load = {load};</script>".encode())

    def log_message(self, format, *args):
        pass


class ConnectionClosed(Exception):
    pass


class DevToolsClient:
    def __init__(self, port):
        # The server takes one client at a time, and turns another away until it's done with the previous one.
        deadline = time.monotonic() + TIMEOUT_SECONDS
        while True:
            self.socket = socket.create_connection(("127.0.0.1", port), timeout=TIMEOUT_SECONDS)
            self.buffer = b""
            self.console = None
            try:
                self.receive()
                return
            except ConnectionClosed:
                self.socket.close()
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.05)

    def send(self, packet):
        data = json.dumps(packet).encode()
        self.socket.sendall(str(len(data)).encode() + b":" + data)

    def receive(self):
        while True:
            separator = self.buffer.find(b":")
            if separator != -1:
                length = int(self.buffer[:separator])
                end = separator + 1 + length
                if len(self.buffer) >= end:
                    packet = json.loads(self.buffer[separator + 1 : end])
                    self.buffer = self.buffer[end:]
                    return packet
            chunk = self.socket.recv(65536)
            if not chunk:
                raise ConnectionClosed("The DevTools server closed the connection")
            self.buffer += chunk

    def receive_matching(self, predicate):
        while True:
            packet = self.receive()
            # The server replaces the frame target whenever a load finishes, and the new target's form can arrive
            # at any point of an exchange: follow it, as a client would, so that later requests go to the live target.
            if packet.get("type") == "target-available-form":
                self.console = packet["target"]["consoleActor"]
            if predicate(packet):
                return packet

    def tab(self):
        self.send({"to": "root", "type": "listTabs"})
        tabs = self.receive_matching(lambda packet: packet.get("from") == "root" and "tabs" in packet)["tabs"]
        assert len(tabs) == 1, tabs
        return tabs[0]

    def watch_frame_targets(self):
        tab = self.tab()["actor"]
        self.send({"to": tab, "type": "getWatcher"})
        watcher = self.receive_matching(lambda packet: packet.get("from") == tab and "actor" in packet)["actor"]
        self.send({"to": watcher, "type": "watchTargets", "targetType": "frame"})
        self.follow_frame_target()
        return watcher

    def follow_frame_target(self):
        self.receive_matching(lambda packet: packet.get("type") == "target-available-form")

    def submit(self, script):
        # Hands the script to the current target's console, and returns that console and the script's resultID once the
        # console accepts it. Each request gets one answer: a resultID, or an unknownActor error naming the console if a
        # target switch removed it first. Only the error means the request was lost, so ask the new target's console
        # again then. A target switch alone doesn't: The old console stays registered until a deferred task removes it,
        # so it may still accept a request that arrives after the switch. An error for an earlier console is stale.
        def unknown_actor(packet, console):
            return packet.get("error") == "unknownActor" and console in packet.get("message", "")

        while True:
            console = self.console
            self.send({"to": console, "type": "evaluateJSAsync", "text": script})
            packet = self.receive_matching(
                lambda packet, console=console: (
                    (packet.get("from") == console and "resultID" in packet) or unknown_actor(packet, console)
                )
            )
            if "resultID" in packet:
                return console, packet["resultID"]
            if self.console == console:
                self.follow_frame_target()

    def evaluate(self, script):
        # A console that a target switch destroys after accepting the script drops its pending result, so evaluate the
        # script again in the new target's console then.
        while True:
            console, result_id = self.submit(script)
            result = self.receive_matching(
                lambda packet, console=console, result_id=result_id: (
                    (packet.get("type") == "evaluationResult" and packet.get("resultID") == result_id)
                    or self.console != console
                )
            )
            if self.console != console:
                continue
            assert not result.get("hasException"), result.get("exceptionMessage")
            return result.get("result")

    def close(self):
        self.socket.close()


def wait_until(description, condition):
    deadline = time.monotonic() + TIMEOUT_SECONDS
    while time.monotonic() < deadline:
        if condition():
            return
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting until {description}")


def wait_for_page(client, url, path):
    # The tab takes the title of the page's document once that document is active.
    def tab_shows_page():
        tab = client.tab()
        return tab.get("url") == url and tab.get("title") == path

    wait_until(f"the tab shows {url}", tab_shows_page)


def launch(ladybird_binary, profile, url, option="--expose-internals-object"):
    command = [
        ladybird_binary,
        "--headless=manual",
        f"--profile-path={profile}",
        "--devtools=0",
        option,
        url,
    ]
    process = subprocess.Popen(command, stderr=subprocess.PIPE, bufsize=0)
    try:
        port = wait_for_port(process)
        threading.Thread(target=shutil.copyfileobj, args=(process.stderr, sys.stderr.buffer), daemon=True).start()
        return process, port, DevToolsClient(port)
    except BaseException:
        stop(process)
        raise


def stop(process):
    process.terminate()
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def assert_page_survives_disconnects(devtools_port, path, load):
    # The closed client disconnected DevTools from the page that displays the tab, so that page must still hold the
    # document it loaded: The tab would have reloaded into another page had it crashed.
    client = DevToolsClient(devtools_port)
    try:
        client.watch_frame_targets()
        page_load = client.evaluate("window.load")
        assert page_load == load, f"window.load is {page_load!r}"
    finally:
        client.close()
    assert load_count(path) == load, f"{path} was loaded {load_count(path)} times"


def test_cross_site_navigation(ladybird_binary, profile, server):
    source_url = f"http://127.0.0.1:{server.server_port}/source"
    target_url = f"http://localhost:{server.server_port}/target"
    process, devtools_port, client = launch(ladybird_binary, profile, source_url)
    try:
        try:
            wait_for_page(client, source_url, "/source")
            client.watch_frame_targets()

            # A cross-site navigation moves the tab into a page of another process. Don't wait for its result: The
            # navigation is what switches the target, so evaluate() would see the result lost, and run the navigation
            # a second time. But the source page's own load can still finish and switch the target before the request
            # arrives, so it needs submit() to hand it to a live console.
            navigate = f"setTimeout(() => location.href = {json.dumps(target_url)}, 0)"
            client.submit(navigate)
            wait_for_page(client, target_url, "/target")
        finally:
            client.close()

        assert_page_survives_disconnects(devtools_port, "/target", 1)
        assert process.poll() is None, "The browser exited"
        print("PASS: A DevTools client follows the tab into a cross-site navigation's page")
    finally:
        stop(process)


def test_crash_recovery(ladybird_binary, profile, server):
    url = f"http://127.0.0.1:{server.server_port}/crash"
    process, devtools_port, client = launch(ladybird_binary, profile, url)
    try:
        try:
            wait_for_page(client, url, "/crash")
            client.watch_frame_targets()
            assert client.evaluate("window.load") == 1

            # The headless browser restores the crashed tab into a page of a new process, and the client inspects
            # that page's document once it's active.
            # A target switch can remove the console before the crash request reaches it, and the server then drops
            # the request: submit() asks the new target's console again, until one accepts it.
            client.submit("internals.panicRenderStateForTesting()")
            # A target form for the crashed page itself can still arrive first.
            wait_until("the client inspects the restored page", lambda: client.evaluate("window.load") == 2)
        finally:
            client.close()

        assert_page_survives_disconnects(devtools_port, "/crash", 2)
        assert process.poll() is None, "The browser exited"
        print("PASS: A DevTools client follows the tab into the page that replaces a crashed one")
    finally:
        stop(process)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("ladybird_binary")
    ladybird_binary = parser.parse_args().ladybird_binary

    server = LocalHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix="ladybird-devtools-") as directory:
            test_cross_site_navigation(ladybird_binary, Path(directory) / "navigation", server)
            test_crash_recovery(ladybird_binary, Path(directory) / "crash", server)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
