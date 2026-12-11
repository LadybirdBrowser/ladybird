#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import os
import shutil
import subprocess
import sys
import tempfile

from pathlib import Path
from typing import Optional

SCREENSHOT = "Screenshot/input/box.html"
REF = "Ref/input/box.html"
REF_EXPECTED = "Ref/expected/box-ref.html"
BUDGETS = "PainterBudgets.ini"
FITS = "1;*;3;4"
TOO_TIGHT = "1;*;3;3"


def create_test_root(source, root):
    for directory in ("Accessibility", "Layout", "Text", "Ref", "Screenshot"):
        for kind in ("input", "expected"):
            (root / directory / kind).mkdir(parents=True)
    (root / "Crash").mkdir()
    (root / "TestConfig.ini").write_text("")
    (root / "Text/input/wpt-import").mkdir()
    for file in ("Fixtures/http-test-server.py", "test-web/results-index.html"):
        (root / file).parent.mkdir()
        shutil.copyfile(source / file, root / file)


def box_page(large, small, metadata=""):
    return f"""<!DOCTYPE html>
{metadata}
<style>
    html {{ background: white; }}
    body {{ margin: 0; }}
    .large {{ width: 10px; height: 10px; background: rgb({large}, 100, 100); }}
    .small {{ width: 2px; height: 2px; background: rgb({small}, 100, 100); }}
</style>
<div class="large"></div>
<div class="small"></div>
"""


def write_budgets(root, painter, *entries):
    (root / BUDGETS).write_text("\n".join(("[Reference]", f"painter={painter}", "[skia-cpu]", *entries, "")))


def check_budgets(binary, source, root):
    env = os.environ.copy()
    wpt = source / "Text/input/wpt-import"
    env["PYTHONPATH"] = os.pathsep.join((str(wpt), str(wpt / "_wpttools")))
    command = [
        str(binary),
        "--test-path",
        str(root),
        "--temporary-profile",
        "-j1",
        "--per-test-timeout",
        "30",
        "--python-executable",
        sys.executable,
    ]

    def run_case(name, expected_exit, *options, completed: Optional[str] = "1/1", verbose=True):
        results = root / name
        verbosity = ["-v", "-v"] if verbose else []
        process = subprocess.run(
            [*command, *verbosity, "--results-dir", str(results), *options],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
        )
        print(f"{name} (exit {process.returncode}):\n{process.stdout}{process.stderr}", flush=True)
        assert process.returncode == expected_exit, f"{name}: expected exit {expected_exit}"
        status = results / "harness-status.txt"
        if completed is None:
            assert not status.exists(), status
        else:
            assert f"completed: {completed}" in status.read_text().splitlines(), status.read_text()
        return process, results

    screenshot = root / SCREENSHOT
    expected_png = root / "Screenshot/expected/box.png"
    screenshot.write_text(box_page(100, 100))
    process, _ = run_case("reference-without-record", 1, "--painter=reference", completed=None)
    assert BUDGETS in process.stderr, process.stderr
    run_case("create-expectation", 0, "--rebaseline")
    original_png = expected_png.read_bytes()
    assert original_png.startswith(b"\x89PNG\r\n\x1a\n"), expected_png

    changed = box_page(101, 103)
    screenshot.write_text(changed)
    run_case("without-budgets", 1)

    write_budgets(root, "skia-cpu", f"*={FITS}")
    run_case("reference-ignores-budget", 1, "--painter=reference")

    write_budgets(root, "wgpu", f"*={FITS}")
    run_case("default-budget-fits", 0)
    process, _ = run_case("wrong-reference", 1, "--painter=reference", completed="0/1")
    assert "wrong painter" in process.stderr, process.stderr

    write_budgets(root, "wgpu", f"*={TOO_TIGHT}")
    process, _ = run_case("default-budget-too-tight", 1)
    assert "(PainterBudgets.ini [skia-cpu] *)" in process.stderr, process.stderr
    screenshot.write_text(box_page(101, 103, '<meta name="fuzzy" content="maxDifference=0-3;totalPixels=0-104">'))
    run_case("meta-budget-fits", 0)
    screenshot.write_text(changed)

    write_budgets(root, "wgpu", f"*={FITS}", f"{SCREENSHOT}={TOO_TIGHT}")
    process, _ = run_case("test-budget-replaces-default", 1)
    assert f"({BUDGETS} [skia-cpu] {SCREENSHOT})" in process.stderr, process.stderr

    ref = root / REF
    (root / REF_EXPECTED).write_text(box_page(100, 100))
    ref.write_text(box_page(101, 103, '<link rel="match" href="../expected/box-ref.html">'))
    write_budgets(root, "wgpu", f"*={FITS}")
    process, _ = run_case("ref-ignores-default", 1, completed="2/2")
    assert f"Fail: {REF}\n" in process.stdout and f"Fail: {SCREENSHOT}\n" not in process.stdout, process.stdout

    write_budgets(root, "wgpu", f"*={FITS}", f"{REF}={FITS}")
    run_case("ref-budget-fits", 0, completed="2/2")
    run_case("variant-uses-ref-budget", 0, "-f", f"{REF}?variant=example")
    ref.write_text(box_page(101, 103, '<link rel="mismatch" href="../expected/box-ref.html">'))
    run_case("ref-mismatch-ignores-budget", 0, completed="2/2")
    ref.write_text(box_page(101, 103, '<link rel="match" href="../expected/box-ref.html">'))

    write_budgets(root, "wgpu", f"{REF}={FITS}")
    process, results = run_case("rebaseline-refused", 1, "--rebaseline", completed="2/2", verbose=False)
    assert expected_png.read_bytes() == original_png, expected_png
    message = (
        f"{SCREENSHOT}: not rebaselined: this run paints with Skia on the CPU, "
        "and Screenshot/expected is written by wgpu"
    )
    assert message in process.stderr, process.stderr
    assert process.stderr.count("test-web: 1 Screenshot tests were not rebaselined.") == 1, process.stderr
    for kind in ("actual", "expected", "diff"):
        assert (results / f"{SCREENSHOT}.{kind}.png").is_file(), results

    expected_png.unlink()
    _, results = run_case("missing-expectation", 1, completed="2/2")
    assert (results / f"{SCREENSHOT}.actual.png").is_file(), results
    process, results = run_case("rebaseline-missing-refused", 1, "--rebaseline", completed="2/2")
    assert message in process.stderr, process.stderr
    assert not expected_png.exists() and (results / f"{SCREENSHOT}.actual.png").is_file(), results

    (root / BUDGETS).write_text("[Reference]\npainter=wgpu\n[lavapip]\n")
    process, _ = run_case("unknown-section", 1, completed=None)
    assert BUDGETS in process.stderr and "lavapip" in process.stderr, process.stderr


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("test_web", type=Path)
    args = parser.parse_args()
    source = Path(os.environ["LADYBIRD_SOURCE_DIR"]).resolve() / "Tests/LibWeb"
    with tempfile.TemporaryDirectory(prefix="test-web-painter-budgets-") as temporary:
        root = Path(temporary).resolve()
        create_test_root(source, root)
        check_budgets(args.test_web.resolve(), source, root)


if __name__ == "__main__":
    main()
