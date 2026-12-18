#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

import subprocess
import sys
import tempfile
import time

from pathlib import Path

from devtools import Connection
from devtools import free_port


class Client(Connection):
    def __init__(self, port):
        super().__init__(port, timeout=30)
        self.resources = []
        self.receive()

    def receive(self):
        packet = super().receive()
        if packet.get("type") == "resources-available-array":
            for kind, entries in packet["array"]:
                if kind in ("console-message", "error-message"):
                    self.resources.extend(entries)
        return packet

    def request(self, actor, kind, **options):
        self.send({"to": actor, "type": kind, **options})
        return self.wait_for(lambda p: p.get("from") == actor and "type" not in p)

    def attach(self, tab):
        watcher = self.request(tab["actor"], "getWatcher")["actor"]
        self.send({"to": watcher, "type": "watchTargets", "targetType": "frame"})
        target = self.wait_for(lambda p: p.get("type") == "target-available-form")["target"]
        self.request(watcher, "watchResources", resourceTypes=["console-message", "error-message"])
        return target

    def evaluate(self, target, text):
        result = self.request(target["consoleActor"], "evaluateJSAsync", text=text)
        return self.wait_for(lambda p: p.get("type") == "evaluationResult" and p["resultID"] == result["resultID"])[
            "result"
        ]


def check_console(client):
    deadline = time.monotonic() + 30
    while True:
        tabs = client.request("root", "listTabs")["tabs"]
        host = next((t for t in tabs if t.get("title") == "ready"), None)
        driver = next((t for t in tabs if "extension-debugging.html" in t["url"]), None)
        if host and driver and driver.get("title") and driver["title"] != driver["url"]:
            break
        if time.monotonic() > deadline:
            raise RuntimeError(tabs)
        time.sleep(0.05)

    target = client.attach(host)
    assert client.evaluate(target, "typeof isolated") == "undefined"
    client.evaluate(target, 'postMessage("live", "*")')
    while not any("live" in entry.get("arguments", []) for entry in client.resources):
        client.receive()
    while sum("pageError" in entry for entry in client.resources) < 4:
        client.receive()
    logs = [entry for entry in client.resources if "arguments" in entry]
    assert logs[0]["arguments"] == ["before"] and logs[-2]["arguments"] == ["after"], logs
    isolated = logs[1:-2] + logs[-1:]
    levels = [entry["level"] for entry in isolated]
    assert levels == ["log", "warn", "error", "info", "debug", "error", "trace", "log"], logs
    assert isolated[0]["arguments"] == ["isolated log", "Object"] and isolated[-1]["arguments"] == ["live", "Object"]
    uuid = host["url"].split("/")[2].split(".")[0]
    url = f"moz-extension://{uuid}/content.js"
    for entry, line in zip(isolated, [3, 4, 5, 6, 7, 8, 10, 14]):
        assert entry["filename"] == url and entry["lineNumber"] == line and entry["columnNumber"] > 0, entry
        assert entry["addonId"] == driver["title"], entry
    trace = isolated[-2]
    assert trace["arguments"] == ["isolated trace"], trace
    frame = trace["stacktrace"][0]
    assert frame["functionName"] == "traceFromContent" and frame["filename"] == url, frame
    assert frame["lineNumber"] == 10 and frame["columnNumber"] == trace["columnNumber"], frame
    errors = [entry["pageError"] for entry in client.resources if "pageError" in entry]
    expected = {
        "isolated rejection": (True, 16),
        "isolated throw": (False, 22),
        "plain rejection": (True, 17),
        "plain throw": (False, 19),
    }
    for error in errors:
        rejected, line = expected.pop(error["exception"]["preview"]["message"])
        assert error["isPromiseRejection"] == rejected, error
        assert error.get("sourceName") == url and error["lineNumber"] == line and error["columnNumber"] > 0, error
        assert error["addonId"] == driver["title"]
    assert not expected, expected
    client.evaluate(client.attach(driver), 'postMessage("finish", "*")')


def run_test(binary):
    port = free_port()
    with tempfile.TemporaryDirectory() as results, tempfile.TemporaryFile(mode="w+") as log:
        command = [
            binary,
            "--test-path",
            str(Path(__file__).resolve().parent),
            "-j",
            "1",
            "-t",
            "60",
            "-v",
            "-v",
            "-v",
            "-f",
            "Text/input/WebExtensions/extension-debugging.html?rdp",
            "--results-dir",
            results,
            f"--devtools={port}",
        ]
        with subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=log) as process:
            try:
                client = Client(port)
                check_console(client)
                client.socket.close()
                if process.wait(timeout=30):
                    raise RuntimeError("test-web failed")
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
                log.seek(0)
                output = log.read()
                if process.returncode:
                    print(output)
            assert "isolated throw" in output and "isolated rejection" in output
            assert "isolated log" not in output and "isolated trace" not in output


if __name__ == "__main__":
    run_test(sys.argv[1])
