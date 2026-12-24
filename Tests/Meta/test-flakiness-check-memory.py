#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import contextlib
import io
import os
import runpy
import sys
import unittest

from pathlib import Path
from unittest.mock import patch

MODULE = runpy.run_path(str(Path(os.environ["LADYBIRD_SOURCE_DIR"]) / "Meta/check-test-flakiness.py"))
AVAILABLE_MEMORY = MODULE["available_memory"]
SUITE = MODULE["Suite"]
MIB = 1024**2


class TestFlakinessCheckMemory(unittest.TestCase):
    def level_that_fits(self, available, memory_per_run):
        suite = SUITE("TestExample", "TestBinary", ".", {}, None, memory_per_run)
        output = io.StringIO()
        with (
            patch.dict(suite.level_that_fits_in_memory.__globals__, {"available_memory": lambda: available}),
            contextlib.redirect_stdout(output),
            contextlib.redirect_stderr(output),
        ):
            return suite.level_that_fits_in_memory(12), output.getvalue()

    @unittest.skipUnless(sys.platform in ("darwin", "linux"), "The available memory is only known on macOS and Linux")
    def test_available_memory_is_part_of_the_memory_of_the_machine(self):
        available = AVAILABLE_MEMORY()
        self.assertIsNotNone(available)
        self.assertGreater(available, 0)
        self.assertLess(available, os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE"))

    def test_level_is_lowered_to_what_fits_in_memory(self):
        level, output = self.level_that_fits(32000 * MIB, 4000 * MIB)
        self.assertEqual(level, 6)
        self.assertIn("lowering -j12 to -j6", output)

    def test_at_least_two_runs_go_on_at_once(self):
        level, output = self.level_that_fits(1000 * MIB, 4000 * MIB)
        self.assertEqual(level, 2)
        self.assertIn("lowering -j12 to -j2", output)

    def test_level_that_fits_is_kept(self):
        self.assertEqual(self.level_that_fits(64000 * MIB, 400 * MIB)[0], 12)

    def test_level_is_kept_where_memory_is_not_known(self):
        self.assertEqual(self.level_that_fits(None, 4000 * MIB), (12, ""))


if __name__ == "__main__":
    unittest.main()
