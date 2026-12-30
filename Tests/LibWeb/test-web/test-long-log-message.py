#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile

from pathlib import Path


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("test_web", type=Path)
    args = parser.parse_args()
    source = Path(os.environ["LADYBIRD_SOURCE_DIR"]).resolve()

    with tempfile.TemporaryDirectory(prefix="test-web-long-log-message-") as temporary:
        root = Path(temporary)
        for directory in ("Accessibility", "Layout", "Text", "Ref", "Screenshot"):
            for kind in ("input", "expected"):
                (root / directory / kind).mkdir(parents=True)
        (root / "Crash").mkdir()
        (root / "TestConfig.ini").write_text("")
        for file in ("Fixtures/http-test-server.py", "test-web/results-index.html"):
            (root / file).parent.mkdir()
            shutil.copyfile(source / "Tests/LibWeb" / file, root / file)
        (root / "Text/input/wpt-import").mkdir()
        # test-web logs the whole invalid value at once, which is more than a pipe holds.
        value = "LONG_LOG_MESSAGE_START" + "x" * (1024 * 1024) + "LONG_LOG_MESSAGE_END"
        (root / "Ref/input/long-log-message.html").write_text(
            '<!doctype html><link rel="match" href="../expected/green.html">'
            f'<meta name="fuzzy" content="{value}">'
            "<style>html,body{margin:0;background:green}</style>"
        )
        (root / "Ref/expected/green.html").write_text(
            "<!doctype html><style>html,body{margin:0;background:green}</style>"
        )

        results = root / "results"
        env = os.environ.copy()
        # The echo server imports its vendored tools even though these fixtures use only file URLs. Keep those tools
        # outside the private input tree so test discovery cannot collect their own HTML fixtures.
        wpt = source / "Tests/LibWeb/Text/input/wpt-import"
        env["PYTHONPATH"] = os.pathsep.join((str(wpt), str(wpt / "_wpttools")))
        process = subprocess.run(
            [
                str(args.test_web.resolve()),
                "--test-path",
                str(root),
                "-j1",
                "--per-test-timeout",
                "30",
                "--python-executable",
                sys.executable,
                "--results-dir",
                str(results),
            ],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=100,
        )
        print(process.stdout, flush=True)
        assert process.returncode == 0, f"unexpected exit status {process.returncode}"
        status = dict(
            line.split(": ", 1) for line in (results / "harness-status.txt").read_text().splitlines() if ": " in line
        )
        assert status["completed"] == "1/1" and status["pass"] == "1", status
        logs = (results / "helper-process-logs.html").read_text()
        shortened = re.sub("x{100,}", lambda run: f"<{len(run.group())} times x>", logs)
        assert value in logs, f"the message is not in the logs whole: {shortened[-8000:]!r}"


if __name__ == "__main__":
    main()
