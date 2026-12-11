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


def create_test_root(source, root):
    for directory in ("Accessibility", "Layout", "Text", "Ref", "Screenshot"):
        for kind in ("input", "expected"):
            (root / directory / kind).mkdir(parents=True)
    (root / "Crash").mkdir()
    (root / "TestConfig.ini").write_text("")
    for file in ("Fixtures/http-test-server.py", "test-web/results-index.html"):
        (root / file).parent.mkdir()
        shutil.copyfile(source / "Tests/LibWeb" / file, root / file)
    (root / "Text/input/wpt-import").mkdir()
    page = "<!doctype html><style>body { background: green; }</style>"
    (root / "Ref/input/green.html").write_text(page + '<link rel="match" href="../expected/green.html">')
    (root / "Ref/expected/green.html").write_text(page)


def run_case(binary, source, root, name, painter=None):
    results = root / name
    env = os.environ.copy()
    wpt = source / "Tests/LibWeb/Text/input/wpt-import"
    env["PYTHONPATH"] = os.pathsep.join((str(wpt), str(wpt / "_wpttools")))
    options = [] if painter is None else [f"--painter={painter}"]
    if painter == "gpu":
        options.append("--disable-features=wgpu_painting")
    process = subprocess.run(
        [
            str(binary),
            "--test-path",
            str(root),
            "-j1",
            "--python-executable",
            sys.executable,
            "--results-dir",
            str(results),
            *options,
        ],
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )
    print(f"{name} (exit {process.returncode}):\n{process.stdout}{process.stderr}", flush=True)

    should_fail = painter in ("software", "gpu")
    assert (process.returncode != 0) == should_fail, f"{name}: unexpected exit status {process.returncode}"
    assert ("wrong painter" in process.stderr) == should_fail, process.stderr

    status = dict(
        line.split(": ", 1) for line in (results / "harness-status.txt").read_text().splitlines() if ": " in line
    )
    assert status["completed"] == ("0/1" if should_fail else "1/1"), status
    if should_fail:
        assert status["reason"].startswith("wrong painter:"), status
    else:
        assert status["pass"] == "1", status

    data = (results / "results.js").read_text().strip().removeprefix("const RESULTS_DATA = ").removesuffix(";")
    painters = json.loads(data)["painters"]
    assert painters == [
        {
            "painter": "Skia on the CPU",
            "adapterName": "",
            "backend": "",
            "adapterType": "Other",
            "driver": "",
            "driverInfo": "",
        }
    ], painters


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("test_web", type=Path)
    args = parser.parse_args()
    source = Path(os.environ["LADYBIRD_SOURCE_DIR"]).resolve()
    with tempfile.TemporaryDirectory(prefix="test-web-painter-check-") as temporary:
        root = Path(temporary)
        create_test_root(source, root)
        run_case(args.test_web.resolve(), source, root, "default")
        run_case(args.test_web.resolve(), source, root, "software", "software")
        run_case(args.test_web.resolve(), source, root, "gpu-without-wgpu", "gpu")
        run_case(args.test_web.resolve(), source, root, "any", "any")


if __name__ == "__main__":
    main()
