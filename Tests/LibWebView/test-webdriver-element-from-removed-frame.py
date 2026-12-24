#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import importlib
import subprocess
import sys

webdriver = importlib.import_module("test-webdriver-delete-session")

ELEMENT = "element-6066-11e4-a52e-4f735466cecf"

RETURN_BODY_FROM_GETTER_THAT_REMOVES_FRAME = """
    const frame = frameElement;
    const body = parent.document.body;
    return {
        get body() {
            frame.remove();
            return body;
        },
    };
"""

# The frame goes away while Find Element waits for an element in it, or before that if this machine is slow, and either
# way the browsing context is no longer open.
DEFINE_FRAME_REMOVAL = """
    window.removeFrameAndAddElementToItsDocument = () => {
        const frame = document.querySelector("iframe");
        const frameDocument = frame.contentDocument;
        const addElementOnceFrameIsGone = () => {
            if (frameDocument.defaultView)
                setTimeout(addElementOnceFrameIsGone, 0);
            else
                frameDocument.body.append(frameDocument.createElement("b"));
        };
        setTimeout(() => {
            frame.remove();
            addElementOnceFrameIsGone();
        }, 200);
    };
"""


def run_test(webdriver_binary):
    process, port = webdriver.launch_webdriver(webdriver_binary, "--headless")
    try:
        session = webdriver.create_session(port)

        def command(method, path, body=None, expected_status=200):
            status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
            assert status == expected_status, raw
            return payload["value"]

        def open_page():
            command("POST", "url", {"url": "data:text/html,<body><iframe srcdoc=frame></iframe>"})

        def body_from_removed_frame():
            command("POST", "frame", {"id": 0})
            script = {"script": RETURN_BODY_FROM_GETTER_THAT_REMOVES_FRAME, "args": []}
            result = command("POST", "execute/sync", script)
            command("POST", "frame", {"id": None})
            assert command("POST", "execute/sync", {"script": "return frames.length", "args": []}) == 0
            return result["body"]

        # An element that has no reference yet gets one.
        open_page()
        assert body_from_removed_frame()[ELEMENT]

        # An element that has a reference keeps it.
        open_page()
        body = command("POST", "element", {"using": "css selector", "value": "body"})
        assert body_from_removed_frame() == body
        assert command("GET", f"element/{body[ELEMENT]}/name") == "body"

        open_page()
        command("POST", "timeouts", {"implicit": 30000})
        command("POST", "execute/sync", {"script": DEFINE_FRAME_REMOVAL, "args": []})
        command("POST", "frame", {"id": 0})
        command("POST", "execute/sync", {"script": "parent.removeFrameAndAddElementToItsDocument()", "args": []})
        error = command("POST", "element", {"using": "css selector", "value": "b"}, expected_status=404)
        assert error["error"] == "no such window", error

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
