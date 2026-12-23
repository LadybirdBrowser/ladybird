#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import importlib
import subprocess
import sys

webdriver = importlib.import_module("test-webdriver-delete-session")


def run_test(webdriver_binary):
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session = webdriver.create_session(port)

        def command(method, path, body=None):
            status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        command("POST", "url", {"url": 'data:text/html,<input type=checkbox title="" disabled>'})
        (element,) = command("POST", "element", {"using": "css selector", "value": "input"}).values()

        expected = {"data-missing": None, "title": "", "checked": None, "disabled": "true"}
        attributes = {name: command("GET", f"element/{element}/attribute/{name}") for name in expected}
        webdriver.request(port, "DELETE", f"/session/{session}")
        assert attributes == expected, attributes
    finally:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


if __name__ == "__main__":
    run_test(sys.argv[1])
