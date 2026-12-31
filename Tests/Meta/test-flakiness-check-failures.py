#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import contextlib
import io
import json
import os
import runpy
import shlex
import subprocess
import sys
import tempfile
import unittest

from pathlib import Path
from unittest.mock import patch

MODULE = runpy.run_path(str(Path(os.environ["LADYBIRD_SOURCE_DIR"]) / "Meta/check-test-flakiness.py"))
FAILED_RUNS_RELATIVE = MODULE["FAILED_RUNS_RELATIVE"]
WEB_TEST = MODULE["WebTest"]
NAME = "Text/input/example.html"

# Stands in for test-web: Writes the results it is given, if any, along with the diffs of the runs that have one. It can
# go on until it is stopped, and writes the results then. It can leave a process of another session behind, which has the
# same output, and ends once the results are deleted. Its output isn't valid UTF-8.
FAKE_TEST_WEB = """
import json, pathlib, signal, subprocess, sys
results_dir = pathlib.Path(sys.argv[sys.argv.index("--results-dir") + 1])
results_dir.mkdir(parents=True)
if {waits_for_a_signal}:
    signal.pthread_sigmask(signal.SIG_BLOCK, [signal.SIGTERM])
sys.stdout.buffer.write(b"\\xff")
sys.stdout.flush()
if {leaves_a_process}:
    code = "import pathlib, sys, time\\nwhile pathlib.Path(sys.argv[1]).exists(): time.sleep(0.05)"
    subprocess.Popen([sys.executable, "-c", code, str(results_dir)], start_new_session=True)
# The check can stop this process as soon as the status says that a test timed out.
(results_dir / "harness-status.txt").write_text({status!r})
tests = json.loads({tests!r})
if {waits_for_a_signal}:
    (results_dir.parent / "started").touch()
    signal.sigwait([signal.SIGTERM])
if tests is None:
    sys.exit(1)
for test in tests:
    diff = test.pop("diff", None)
    if diff is not None:
        path = results_dir / (test["name"] + ".diff.txt")
        path.parent.mkdir(parents=True)
        path.write_text("--- expected\\n+++ expected\\n@@ -1,2 +1,2 @@\\n" + diff)
(results_dir / "results.js").write_text("const RESULTS_DATA = " + json.dumps({{"tests": tests}}) + ";")
sys.exit({exit_status})
"""


class TestFlakinessCheckFailures(unittest.TestCase):
    def run_with_results(
        self, tests, stopped_by=None, status="completed: 100/100\n", exit_status=0, leaves_a_process=False
    ):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        test_web = root / "test-web"
        script = root / "test-web.py"
        script.write_text(
            FAKE_TEST_WEB.format(
                exit_status=exit_status,
                leaves_a_process=leaves_a_process,
                status=status,
                tests=json.dumps(tests),
                waits_for_a_signal=stopped_by is not None,
            )
        )
        test_web.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(script))} "$@"\n')
        test_web.chmod(0o755)
        args = argparse.Namespace(
            build_dir=root / "build",
            per_test_timeout=30,
            python_executable=sys.executable,
            repeat=100,
            source_dir=root,
            test_web_binary=test_web,
        )
        web_test = WEB_TEST(NAME, args, root / "results")
        self.build_dir = args.build_dir
        output = io.StringIO()
        with contextlib.redirect_stderr(output):
            started = root / "results/started"

            def monotonic():
                if stopped_by == "check" and started.exists():
                    sys.exit(143)
                return int(stopped_by == "deadline" and started.exists())

            with patch.dict(WEB_TEST.run.__globals__, {"time": argparse.Namespace(monotonic=monotonic)}):
                result = web_test.run(1, 1)
        return result, output.getvalue(), self.kept_dirs()

    def kept_dirs(self):
        return list((self.build_dir / FAILED_RUNS_RELATIVE).glob("*"))

    def test_failed_runs_are_described_and_kept(self):
        wrong_output = {"name": f"run-7/{NAME}", "result": "Fail", "diff": " same\n-count: 10\n+count: 9\n"}
        result, output, kept_dirs = self.run_with_results(
            [
                wrong_output,
                {**wrong_output, "name": f"run-12/{NAME}"},
                {"name": f"run-40/{NAME}", "result": "Crashed"},
            ]
        )
        self.assertEqual((result.failures, result.runs, result.timed_out), (3, 100, False))
        self.assertIn("Fail in run 7, 12\n      -count: 10\n      +count: 9\n", output)
        self.assertIn("Crashed in run 40\n", output)
        self.assertNotIn("same", output)
        self.assertEqual(len(kept_dirs), 1)
        self.assertTrue((kept_dirs[0] / f"run-7/{NAME}.diff.txt").exists())

    def test_a_timeout_is_described_along_with_the_harness_status(self):
        result, output, kept_dirs = self.run_with_results([{"name": f"run-3/{NAME}", "result": "Timeout"}])
        self.assertTrue(result.timed_out)
        self.assertIn("Timeout in run 3\n", output)
        self.assertIn("completed: 100/100", output)
        self.assertEqual(len(kept_dirs), 1)

    def test_every_run_is_named_however_many_ways_they_failed_in(self):
        tests = [{"name": f"run-{i}/{NAME}", "result": "Fail", "diff": f"+{i}{'x' * 10000}\n"} for i in range(1, 21)]
        _, output, _ = self.run_with_results([*tests, {"name": f"run-21/{NAME}", "result": "Crashed"}])
        for i in range(1, 21):
            self.assertIn(f"Fail in run {i}\n", output)
        self.assertIn("Crashed in run 21\n", output)
        self.assertLess(len(output), 5000)

    def test_an_image_comparison_is_described(self):
        entry = {"name": f"run-1/{NAME}", "result": "Fail", "pixelErrors": 12, "maxChannelDiff": 3}
        _, output, _ = self.run_with_results([entry])
        self.assertIn("Fail with 12 wrong pixels, off by up to 3 in run 1\n", output)

    def assert_results_are_kept(self):
        kept_dirs = self.kept_dirs()
        self.assertEqual(len(kept_dirs), 1)
        self.assertTrue((kept_dirs[0] / "harness-status.txt").exists())
        self.assertEqual((kept_dirs[0] / "test-web.stdout.txt").read_text(encoding="utf-8"), chr(0xFFFD))

    def test_results_are_kept_at_the_deadline(self):
        for tests, description in (
            ([{"name": f"run-2/{NAME}", "result": "Fail"}], "Fail in run 2\n"),
            ([], "Stopped by the deadline\n"),
            (None, "No results.js that can be read\n"),
        ):
            with self.subTest(tests=tests):
                result, output, _ = self.run_with_results(tests, stopped_by="deadline")
                self.assertIsNone(result)
                self.assertIn(description, output)
                self.assert_results_are_kept()

    def test_results_are_kept_when_the_check_is_stopped(self):
        with self.assertRaises(SystemExit):
            self.run_with_results([], stopped_by="check")
        self.assert_results_are_kept()

    def test_results_are_kept_when_a_timeout_ends_the_run(self):
        for tests in ([], None):
            with self.subTest(tests=tests):
                result, output, _ = self.run_with_results(tests, stopped_by="timeout", status="timeout: 1\n")
                self.assertTrue(result.timed_out)
                self.assertIn("timeout: 1\n", output)
                self.assert_results_are_kept()

    def test_output_is_kept_when_a_process_outlives_test_web(self):
        result, _, _ = self.run_with_results(None, stopped_by="timeout", status="timeout: 1\n", leaves_a_process=True)
        self.assertTrue(result.timed_out)
        self.assert_results_are_kept()

    def test_results_are_kept_when_test_web_does_not_write_any(self):
        with self.assertRaises(RuntimeError):
            self.run_with_results(None)
        self.assert_results_are_kept()

    def test_results_are_kept_when_test_web_fails_without_a_failed_run(self):
        _, output, _ = self.run_with_results([], exit_status=1)
        self.assertIn("test-web exited with status 1, although no run failed\n", output)
        self.assert_results_are_kept()

    def test_results_are_kept_in_a_locale_without_utf_8(self):
        environment = {**os.environ, "LC_ALL": "C", "PYTHONCOERCECLOCALE": "0", "PYTHONUTF8": "0"}
        test = f"{type(self).__name__}.test_results_are_kept_when_a_timeout_ends_the_run"
        subprocess.run([sys.executable, __file__, test], env=environment, check=True, capture_output=True)

    def test_nothing_is_kept_when_every_run_passes(self):
        result, output, kept_dirs = self.run_with_results([])
        self.assertEqual((result.failures, output, kept_dirs), (0, "", []))


if __name__ == "__main__":
    unittest.main()
