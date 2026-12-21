#!/usr/bin/env python3
# Copyright (c) 2026-present, the Ladybird developers.
# SPDX-License-Identifier: BSD-2-Clause

import os
import struct
import subprocess
import sys
import tempfile
import unittest

from pathlib import Path

REPLAY = sys.argv.pop()
CHILD = sys.argv.pop()
EVENT = struct.Struct("=QQQQQIBBH")
ALLOCATE, CALLOC, ALIGNED, REALLOCATE, FREE, COLLECT, END = range(7)


class TestAllocationTrace(unittest.TestCase):
    def record(self, stop=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            if stop:
                (root / "stop").touch()
            env = dict(
                os.environ, LADYBIRD_ALLOC_TRACE_DIR=directory, LADYBIRD_ALLOC_TRACE_STOP_FILE=str(root / "stop")
            )
            subprocess.run([CHILD], env=env, check=True, timeout=30)
            (trace,) = root.glob("*.aktrace")
            self.assertEqual(trace.stat().st_mode & 0o077, 0)
            data = trace.read_bytes()
        self.assertEqual(data[:8], b"AKTRACE2")
        events = list(EVENT.iter_unpack(data[8:]))
        self.assertEqual([i for i, event in enumerate(events) if event[6] == END], [len(events) - 1])
        self.assertEqual(events, sorted(events, key=lambda event: event[0]))
        return events

    def test_recorded_lifetimes(self):
        events = self.record()
        self.assertEqual([event[4] for event in events if event[6] == COLLECT], [0, 1])
        live = {}
        sizes = []
        remote_frees = []
        rust = []
        for _, address, size, capacity, argument, thread, operation, partition, flags in events:
            self.assertNotEqual(thread, 0)
            if flags:
                self.assertEqual(flags, 1)
                rust.append((operation, partition, size))
            if operation in (END, COLLECT):
                continue
            if operation == FREE:
                old_size, owner = live.pop(address)
                if owner != thread:
                    remote_frees.append(old_size)
                continue
            self.assertIn(operation, (ALLOCATE, CALLOC, ALIGNED, REALLOCATE))
            if not address:
                continue
            if operation == REALLOCATE and argument:
                old_size, _ = live.pop(argument)
                if size == 4097:
                    self.assertEqual(old_size, 57)
            self.assertNotIn(address, live)
            sizes.append((operation, partition, size, argument))
            if operation == CALLOC:
                size *= argument
            if operation == ALIGNED:
                self.assertEqual(address % argument, 0)
            self.assertGreaterEqual(capacity, size)
            live[address] = (size, thread)
        self.assertEqual(rust, [(ALIGNED, 10, 31), (REALLOCATE, 10, 43), (ALIGNED, 8, 15)])
        self.assertIn((ALLOCATE, 2, 57, 0), sizes)
        self.assertIn((CALLOC, 0, 37, 13), sizes)
        self.assertIn((CALLOC, 7, 87, 3), sizes)
        self.assertIn((ALIGNED, 4, 71, 64), sizes)
        self.assertIn((REALLOCATE, 2, 4097), [entry[:3] for entry in sizes])
        self.assertIn(4097, remote_frees)
        self.assertGreaterEqual(sizes.count((ALLOCATE, 0, 83, 0)), 600)

    def test_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(os.environ, LADYBIRD_ALLOC_TRACE_DIR=directory, LADYBIRD_ALLOC_TRACE_STOP_FILE="")
            subprocess.run([CHILD], env=env, check=True, timeout=30)
            (trace,) = Path(directory).glob("*.aktrace")
            result = subprocess.run([REPLAY, "time", trace], env=env, check=False, capture_output=True, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Unset LADYBIRD_ALLOC_TRACE_DIR", result.stderr)
            env["LADYBIRD_ALLOC_TRACE_DIR"] = ""
            for mode in ("inspect", "time", "fragmentation"):
                output = subprocess.check_output([REPLAY, mode, trace], env=env, text=True, timeout=30)
                self.assertIn("cross-thread frees", output)
                self.assertIn("3 Rust requests", output)
                self.assertIn("peak requested bytes", output)
                if mode == "fragmentation":
                    self.assertIn("Live pages minus requested", output)
                    self.assertIn("Usable minus requested", output)

            # A truncated recording must fail validation before replay.
            trace.write_bytes(trace.read_bytes()[:-1])
            result = subprocess.run([REPLAY, "time", trace], env=env, check=False, capture_output=True, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"truncated trace", result.stderr)

    def test_explicit_stop(self):
        events = self.record(stop=True)
        last_collect = max(i for i, event in enumerate(events) if event[6] == COLLECT)
        self.assertNotIn(83, [event[2] for event in events[last_collect:] if event[6] == ALLOCATE])

    def test_write_failure_stops_recording_but_allows_allocations(self):
        with tempfile.TemporaryDirectory() as directory:
            env = dict(os.environ, LADYBIRD_ALLOC_TRACE_DIR=directory, LADYBIRD_ALLOC_TRACE_STOP_FILE="")
            result = subprocess.run(
                [CHILD, "--limit-file-size"], env=env, check=True, timeout=30, stderr=subprocess.PIPE
            )
            (trace,) = Path(directory).glob("*.aktrace")
            self.assertLessEqual(trace.stat().st_size, 64)
            self.assertEqual(result.stderr.count(b"Cannot write AK allocation trace"), 1)

    def test_missing_directory_does_not_prevent_allocation(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "missing"
            env = dict(os.environ, LADYBIRD_ALLOC_TRACE_DIR=str(path))
            subprocess.run([CHILD], env=env, check=True, timeout=30, stderr=subprocess.PIPE)
            self.assertFalse(path.exists())


if __name__ == "__main__":
    unittest.main()
