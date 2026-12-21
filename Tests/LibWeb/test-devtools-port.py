#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

import socket
import subprocess
import sys
import tempfile

from devtools import Connection
from devtools import wait_for_port


def check_port(binary, requested_port):
    with tempfile.TemporaryDirectory() as profile, tempfile.TemporaryFile() as log:
        command = [
            binary,
            "--headless=manual",
            f"--profile-path={profile}",
            f"--devtools={requested_port}",
            "about:blank",
        ]
        with subprocess.Popen(command, stderr=log) as browser:
            try:
                port = wait_for_port(browser, log)
                assert requested_port == 0
                client = Connection(port, timeout=5)
                with client.socket:
                    assert client.receive()["from"] == "root"
            finally:
                browser.terminate()
                try:
                    browser.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    browser.kill()


def run_test(binary):
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        try:
            check_port(binary, listener.getsockname()[1])
        except RuntimeError as error:
            assert "bind: Address already in use" in str(error), error
        else:
            raise AssertionError("DevTools started on an occupied port")
        check_port(binary, 0)


if __name__ == "__main__":
    run_test(sys.argv[1])
