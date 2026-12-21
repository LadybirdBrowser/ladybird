# Copyright (c) 2026-present, the Ladybird developers.
# SPDX-License-Identifier: BSD-2-Clause

import time


def wait_for_webdriver(process, log_path):
    deadline = time.monotonic() + 10
    with log_path.open("rb") as log:
        line = b""
        while time.monotonic() < deadline:
            chunk = log.readline()
            if not chunk:
                if process.poll() is not None:
                    raise RuntimeError(f"WebDriver exited with status {process.returncode} before reporting its port")
                time.sleep(0.05)
                continue
            line += chunk
            if line.endswith(b"\n"):
                if line.startswith(b"Listening on 127.0.0.1:"):
                    return f"http://127.0.0.1:{int(line.rsplit(b':', 1)[1])}"
                line = b""
    raise TimeoutError("Timed out waiting for WebDriver to report its port")
