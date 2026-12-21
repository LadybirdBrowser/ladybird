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
        self.tabs_changed = False
        self.receive()

    def receive(self):
        packet = super().receive()
        if packet.get("error"):
            raise AssertionError(packet)
        if packet.get("type") == "tabListChanged":
            self.tabs_changed = True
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
    while sum("pageError" in entry for entry in client.resources) < 6:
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
    broken = f"moz-extension://{uuid}/module.js"
    syntax = next(error for error in errors if error["exception"]["class"] == "SyntaxError")
    errors.remove(syntax)
    assert syntax.get("sourceName") == broken and syntax["lineNumber"] == 2 and syntax["columnNumber"] == 1, syntax
    assert syntax["addonId"] == driver["title"]
    sources = client.request(target["threadActor"], "sources")["sources"]
    source = next(source for source in sources if source["url"] == broken)
    assert "export { value }" in client.request(source["actor"], "source")["source"]
    expected = {
        "isolated rejection": (True, 16),
        "isolated throw": (False, 23),
        "Could not establish connection. Receiving end does not exist.": (True, 21),
        "plain rejection": (True, 17),
        "plain throw": (False, 19),
    }
    for error in errors:
        preview = error["exception"]["preview"]
        if preview["message"] == "isolated throw":
            assert f"moz-extension://{uuid}/start.js:" in preview["stack"], error
        rejected, line = expected.pop(preview["message"])
        assert error["isPromiseRejection"] == rejected, error
        assert error.get("sourceName") == url and error["lineNumber"] == line and error["columnNumber"] > 0, error
        assert error["addonId"] == driver["title"]
    assert not expected, expected
    return client.attach(driver), target, broken


def check_popup(client, driver, host):
    client.tabs_changed = False
    client.evaluate(driver, 'internals.openExtensionPopup(document.title).then(error => console.log("opened", error))')
    while not client.tabs_changed:
        client.receive()
    tabs = client.request("root", "listTabs")["tabs"]
    first = next(tab for tab in tabs if tab["title"] == "Debugging (popup)")
    client.tabs_changed = False
    while not any("opened" in entry.get("arguments", []) for entry in client.resources):
        client.receive()
    assert any(entry.get("arguments") == ["opened", ""] for entry in client.resources), client.resources
    tabs = client.request("root", "listTabs")["tabs"]
    popups = [tab for tab in tabs if tab["url"].endswith("/popup.html")]
    assert len(popups) == 1 and popups[0]["title"] == "Debugging (popup)", tabs
    assert popups[0]["actor"] == first["actor"]
    if first["url"] == "about:blank":
        assert client.tabs_changed
    popup = client.attach(popups[0])
    assert client.evaluate(popup, "popupName") == "Debugging"
    assert any(entry.get("arguments") == ["popup loaded"] for entry in client.resources)
    assert client.request(popup["inspectorActor"], "getWalker")["walker"]
    sources = client.request(popup["threadActor"], "sources")["sources"]
    assert any(source["url"].endswith("/popup.js") for source in sources)
    client.tabs_changed = False
    client.evaluate(popup, 'location.hash = "details"')
    while not client.tabs_changed:
        client.receive()
    tabs = client.request("root", "listTabs")["tabs"]
    updated = next(tab for tab in tabs if tab["browserId"] == popups[0]["browserId"])
    assert updated["url"] == popups[0]["url"] + "#details", updated
    assert updated["actor"] == popups[0]["actor"], updated
    client.tabs_changed = False
    client.send({"to": popup["consoleActor"], "type": "evaluateJSAsync", "text": "window.close()"})
    while not client.tabs_changed:
        client.receive()
    tabs = client.request("root", "listTabs")["tabs"]
    assert all(tab["browserId"] != popups[0]["browserId"] for tab in tabs)
    assert "tab" not in client.request("root", "getTab", browserId=popups[0]["browserId"])
    assert client.evaluate(host, "document.title") == "ready"
    client.evaluate(driver, 'postMessage("finish", "*")')


def run_test(binary):
    port = free_port()
    with tempfile.TemporaryDirectory() as results, tempfile.TemporaryFile(mode="w+") as log:
        command = [
            binary,
            "--run-extension-tests",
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
                driver, host, broken = check_console(client)
                check_popup(client, driver, host)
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
            assert f"{broken}:2:1" in output, output
            assert "isolated throw" in output and "isolated rejection" in output
            assert "isolated log" not in output and "isolated trace" not in output


if __name__ == "__main__":
    run_test(sys.argv[1])
