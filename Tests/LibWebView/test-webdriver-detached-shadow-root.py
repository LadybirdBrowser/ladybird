#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import importlib
import subprocess
import sys

webdriver = importlib.import_module("test-webdriver-delete-session")

SHADOW_ROOT = "shadow-6066-11e4-a52e-4f735466cecf"


def run_test(webdriver_binary):
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session = webdriver.create_session(port)

        def command(method, path, body=None, expected_status=200):
            status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
            assert status == expected_status, raw
            return payload["value"]

        def expect_shadow_root_detached_by(script):
            (element,) = command("POST", "element", {"using": "css selector", "value": "#host"}).values()
            shadow_root = command("GET", f"element/{element}/shadow")[SHADOW_ROOT]
            find = {"using": "css selector", "value": "*"}
            command("POST", f"shadow/{shadow_root}/element", find)
            command("POST", "execute/sync", {"script": script, "args": []})
            error = command("POST", f"shadow/{shadow_root}/element", find, expected_status=404)
            assert error["error"] == "detached shadow root", error

        command(
            "POST", "url", {"url": "data:text/html,<div id=host><template shadowrootmode=open><b></b></template></div>"}
        )
        expect_shadow_root_detached_by("document.getElementById('host').remove()")

        # Media controls take their shadow root off its host.
        command("POST", "url", {"url": "data:text/html,<video id=host controls></video>"})
        expect_shadow_root_detached_by("document.getElementById('host').controls = false")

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
