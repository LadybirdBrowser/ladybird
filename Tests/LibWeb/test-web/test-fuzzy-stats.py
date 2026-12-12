#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile

from pathlib import Path

TEST = "Ref/input/fuzzy-two-tiers-any-count.html"
REFERENCE = "Ref/expected/fuzzy-two-tiers-ref.html"


def run_case(binary, source, root, name, write_stats):
    results = root / name
    env = os.environ.copy()
    wpt = source / "Text/input/wpt-import"
    env["PYTHONPATH"] = os.pathsep.join((str(wpt), str(wpt / "_wpttools")))

    command = [
        str(binary),
        "--test-path",
        str(root),
        "--temporary-profile",
        "-j1",
        "-v",
        "-v",
        "--per-test-timeout",
        "30",
        "--python-executable",
        sys.executable,
        "--results-dir",
        str(results),
    ]
    if write_stats:
        command.append("--write-fuzzy-stats")

    process = subprocess.run(
        command,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=100,
    )
    print(f"{name}:\n{process.stdout}", flush=True)
    assert process.returncode == 0, f"{name}: unexpected exit status {process.returncode}"
    status = (results / "harness-status.txt").read_text().splitlines()
    assert "completed: 1/1" in status and "pass: 1" in status, status

    stats = results / "fuzzy-stats.json"
    if not write_stats:
        assert not stats.exists(), stats
        return

    records = json.loads(stats.read_text())
    assert records == [
        {
            "test": TEST,
            "mode": "Ref",
            "painter": "skia-cpu",
            "reference": (root / REFERENCE).as_uri(),
            "run": 1,
            "width": 800,
            "height": 600,
            "matched": True,
            "maxDifference": 3,
            "totalPixels": 104,
            "pixelsAbove1": 4,
            "pixelsAbove2": 4,
            "pixelsAbove3": 0,
            "pixelsAbove8": 0,
        }
    ], records


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("test_web", type=Path)
    args = parser.parse_args()
    source = Path(os.environ["LADYBIRD_SOURCE_DIR"]).resolve() / "Tests/LibWeb"
    with tempfile.TemporaryDirectory(prefix="test-web-fuzzy-stats-") as temporary:
        root = Path(temporary).resolve()
        for directory in ("Accessibility", "Layout", "Text", "Ref", "Screenshot"):
            for kind in ("input", "expected"):
                (root / directory / kind).mkdir(parents=True)
        (root / "Crash").mkdir()
        (root / "TestConfig.ini").write_text("")
        (root / "Text/input/wpt-import").mkdir()
        for file in ("Fixtures/http-test-server.py", "test-web/results-index.html", TEST, REFERENCE):
            (root / file).parent.mkdir(exist_ok=True)
            shutil.copyfile(source / file, root / file)

        run_case(args.test_web.resolve(), source, root, "without-stats", False)
        run_case(args.test_web.resolve(), source, root, "with-stats", True)


if __name__ == "__main__":
    main()
