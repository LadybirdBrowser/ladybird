#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import os
import struct
import subprocess
import sys
import tempfile
import unittest

from pathlib import Path

CHECK = Path(os.environ["LADYBIRD_SOURCE_DIR"]) / "Meta/check-windows-imports.py"


def make_pe(*, direct=None, delayed=None, pe32=False):
    image = bytearray(1024)
    image[:2] = b"MZ"
    struct.pack_into("<I", image, 60, 64)
    optional = 88
    directories = optional + (96 if pe32 else 112)
    section = directories + 16 * 8
    struct.pack_into("<4sHH12xH", image, 64, b"PE\0\0", 0x14C if pe32 else 0x8664, 1, section - optional)
    struct.pack_into("<H", image, optional, 0x10B if pe32 else 0x20B)
    struct.pack_into("<I", image, directories - 4, 16)
    struct.pack_into("<8sIIII", image, section, b".rdata", 512, 0x1000, 512, 512)
    if direct:
        struct.pack_into("<II", image, directories + 8, 0x1000, 40)
        struct.pack_into("<IIIII", image, 512, 0, 0, 0, 0x1100, 0x1180)
        struct.pack_into("64s", image, 768, direct)
    if delayed:
        struct.pack_into("<II", image, directories + 13 * 8, 0x1040, 64)
        struct.pack_into("<II", image, 576, 1, 0x1140)
        struct.pack_into("64s", image, 832, delayed)
    return image


class TestWindowsImports(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def check(self):
        return subprocess.run([sys.executable, CHECK, self.root], capture_output=True, text=True)

    def test_optional_imports(self):
        (self.root / "media.exe").write_bytes(make_pe(direct=b"kernel32.dll", delayed=b"MFPlat.DLL"))
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("mfplat.dll", result.stdout.lower())

    def test_required_imports(self):
        (self.root / "camera.EXE").write_bytes(make_pe(direct=b"MF.dll", delayed=b"mfreadwrite.dll"))
        plugins = self.root / "plugins"
        plugins.mkdir()
        (plugins / "plugin.DLL").write_bytes(make_pe(direct=b"MFReadWrite.dll", pe32=True))
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("camera.EXE", result.stderr)
        self.assertIn("mf.dll", result.stderr.lower())
        self.assertIn("plugin.DLL", result.stderr)
        self.assertIn("mfreadwrite.dll", result.stderr.lower())

    def test_both_kinds_of_import(self):
        (self.root / "video.exe").write_bytes(make_pe(direct=b"mfplat.dll", delayed=b"MFPLAT.DLL"))
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("mfplat.dll", result.stderr)

    def test_no_program(self):
        (self.root / "library.dll").write_bytes(make_pe())
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("No executables", result.stderr)

    def test_truncated_imports(self):
        (self.root / "broken.exe").write_bytes(make_pe(direct=b"mfplat.dll")[:530])
        result = self.check()
        self.assertEqual(result.returncode, 1)
        self.assertIn("broken.exe", result.stderr)


if __name__ == "__main__":
    unittest.main()
