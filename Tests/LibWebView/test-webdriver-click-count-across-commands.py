#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import importlib
import subprocess
import time
import urllib.parse

webdriver = importlib.import_module("test-webdriver-delete-session")

PAGE = """<!doctype html>
<style>html, body { margin: 0; } div { width: 200px; height: 100px; }</style>
<div></div>
<script>
window.log = [];
for (const type of ["mousedown", "mouseup", "dblclick"])
    document.querySelector("div").addEventListener(type, e => log.push({ type, detail: e.detail }));
</script>
"""


def perform(port, session_id, actions):
    status, _payload, response = webdriver.request(
        port,
        "POST",
        f"/session/{session_id}/actions",
        {"actions": [{"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": actions}]},
    )
    assert status == 200, response


def run_test(webdriver_binary):
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session_id = webdriver.create_session(port)
        url = "data:text/html," + urllib.parse.quote(PAGE)
        status, _payload, response = webdriver.request(port, "POST", f"/session/{session_id}/url", {"url": url})
        assert status == 200, response

        # Each command restores the input state the last one left, so a click sequence, and a press's count, carry over.
        perform(
            port,
            session_id,
            [
                {"type": "pointerMove", "origin": "viewport", "x": 100, "y": 50},
                {"type": "pointerDown", "button": 0},
            ],
        )
        start = time.monotonic()
        perform(port, session_id, [{"type": "pointerUp", "button": 0}])
        perform(port, session_id, [{"type": "pointerDown", "button": 0}])
        elapsed = time.monotonic() - start
        perform(port, session_id, [{"type": "pointerUp", "button": 0}])

        status, payload, response = webdriver.request(
            port, "POST", f"/session/{session_id}/execute/sync", {"script": "return log;", "args": []}
        )
        assert status == 200, response
        events = [(entry["type"], entry["detail"]) for entry in payload["value"]]
        continued = [("mousedown", 1), ("mouseup", 1), ("mousedown", 2), ("mouseup", 2), ("dblclick", 2)]
        restarted = [("mousedown", 1), ("mouseup", 1), ("mousedown", 1), ("mouseup", 1)]
        # On a loaded machine, the release and the next press can be more than 500ms apart, which rightly starts a new
        # click sequence. Either way, each release carries its press's count.
        if elapsed < 0.4:
            assert events == continued, events
        else:
            assert events in (continued, restarted), events

        status, _payload, response = webdriver.request(port, "DELETE", f"/session/{session_id}")
        assert status == 200, response
        print("PASS: Click sequences carry over between WebDriver commands")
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
    run_test(parser.parse_args().webdriver_binary)


if __name__ == "__main__":
    main()
