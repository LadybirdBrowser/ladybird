#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import importlib
import subprocess
import sys

webdriver = importlib.import_module("test-webdriver-delete-session")

PAGE = (
    "<div style='margin: 1px'>text</div><p style='display: none'><b>hidden</b></p><option>alone</option>"
    "<select><option>first</option><option id='second'>second</option></select>"
    "<option id='after'>after</option>"
)

LISTEN_TO_SELECT = """
    window.events = [];
    const select = document.querySelector("select");
    for (const type of ["mouseover", "mousemove", "mousedown", "input", "change", "mouseup", "click"]) {
        select.addEventListener(type, event => {
            events.push([event.type, event.isTrusted, navigator.userActivation.hasBeenActive]);
        });
    }
"""


def run_test(webdriver_binary):
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session = webdriver.create_session(port)

        def command(method, path, body=None, expected_status=200):
            status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
            assert status == expected_status, raw
            return payload["value"]

        def find(using, value):
            return next(iter(command("POST", "element", {"using": using, "value": value}).values()))

        command("POST", "url", {"url": f"data:text/html,{PAGE}"})

        # A search from the page finds the document element too.
        root = find("tag name", "html")
        assert find("css selector", ":root") == root
        assert command("GET", f"element/{root}/name") == "html"

        # Properties without a computed value of their own have an empty value.
        div = find("css selector", "div")
        assert command("GET", f"element/{div}/css/margin-top") == "1px"
        for name in ("margin", "all", "no-such-property"):
            value = command("GET", f"element/{div}/css/{name}")
            assert value == "", (name, value)

        # An option element without a select element to show it cannot be clicked, whether one comes before it or not.
        for selector in ("option", "#after"):
            option = find("css selector", selector)
            error = command("POST", f"element/{option}/click", {}, expected_status=400)
            assert error["error"] == "element not interactable", (selector, error)

        # A click on an option of a select element fires the events of the user, whose mousedown activates the page.
        script = {"script": LISTEN_TO_SELECT, "args": []}
        command("POST", "execute/sync", script)
        option = find("css selector", "#second")
        command("POST", f"element/{option}/click", {})
        script = {"script": "return [document.querySelector('select').value, events]", "args": []}
        value, events = command("POST", "execute/sync", script)
        assert value == "second", value
        assert events == [
            ["mouseover", True, False],
            ["mousemove", True, False],
            ["mousedown", True, True],
            ["input", True, True],
            ["change", True, True],
            ["mouseup", True, True],
            ["click", True, True],
        ], events

        webdriver.request(port, "DELETE", f"/session/{session}")
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


if __name__ == "__main__":
    run_test(sys.argv[1])
