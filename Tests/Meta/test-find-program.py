#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import os
import shutil
import subprocess
import tempfile
import unittest

from pathlib import Path

SOURCE_DIR = Path(os.environ["LADYBIRD_SOURCE_DIR"])

PROJECT = """
cmake_minimum_required(VERSION 3.25)
project(FindProgramTest LANGUAGES NONE)
set(CMAKE_FIND_USE_CMAKE_SYSTEM_PATH OFF)
set(CMAKE_FIND_USE_SYSTEM_ENVIRONMENT_PATH OFF)
set(CMAKE_C_COMPILER "${CMAKE_SOURCE_DIR}/cc")
set(CMAKE_CXX_COMPILER "${CMAKE_SOURCE_DIR}/c++")
set(LADYBIRD_ENABLE_CCACHE ON)
set(CMAKE_FIND_REQUIRED "${EVERYTHING_REQUIRED}")
include("@SOURCE_DIR@/Meta/CMake/rust_toolchain.cmake")
include("@SOURCE_DIR@/Meta/CMake/setup_ccache.cmake")
foreach (variable RUST_CARGO RUST_RUSTC RUST_TARGET_TRIPLE RUSTC_WRAPPER CMAKE_C_COMPILER_LAUNCHER)
    file(APPEND "${CMAKE_BINARY_DIR}/result.new" "${variable}=${${variable}}\\n")
endforeach()
file(RENAME "${CMAKE_BINARY_DIR}/result.new" "${CMAKE_BINARY_DIR}/result")
"""


class TestFindProgram(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.source = self.root / "source"
        self.build = self.root / "build"
        self.source.mkdir()
        (self.source / "CMakeLists.txt").write_text(PROJECT.replace("@SOURCE_DIR@", SOURCE_DIR.as_posix()))
        self.old = self.toolchain("old", "old-host")
        self.new = self.toolchain("new", "new-host")

    def toolchain(self, name, host):
        directory = self.root / name
        directory.mkdir()
        for program in ("cargo", "rustc", "sccache", "ccache"):
            path = directory / program
            path.write_text(f"#!/bin/sh\necho 'host: {host}'\n")
            path.chmod(0o755)
        return directory

    def run_cmake(self, *arguments):
        environment = {k: v for k, v in os.environ.items() if k != "RUSTC_WRAPPER" and not k.startswith("CMAKE_")}
        return subprocess.run(
            [os.environ["CMAKE_COMMAND"], *arguments], env=environment, capture_output=True, text=True
        )

    def configure(self, *arguments):
        return self.run_cmake(
            "-S",
            self.source,
            "-B",
            self.build,
            "-G",
            os.environ["CMAKE_GENERATOR"],
            f"-DCMAKE_MAKE_PROGRAM={os.environ['CMAKE_MAKE_PROGRAM']}",
            f"-DCMAKE_PROGRAM_PATH={self.old};{self.new}",
            *arguments,
        )

    def assert_configured(self, result, **expected):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        values = dict(line.split("=", 1) for line in (self.build / "result").read_text().splitlines())
        self.assertEqual({name: values[name] for name in expected}, {k: str(v) for k, v in expected.items()})

    def everything_from(self, directory, host):
        return {
            "RUST_CARGO": directory / "cargo",
            "RUST_RUSTC": directory / "rustc",
            "RUST_TARGET_TRIPLE": host,
            "RUSTC_WRAPPER": directory / "sccache",
            "CMAKE_C_COMPILER_LAUNCHER": directory / "ccache",
        }

    def test_keeps_programs_that_exist(self):
        self.assert_configured(self.configure(f"-DRUST_RUSTC={self.new / 'rustc'}"), RUST_RUSTC=self.new / "rustc")
        self.assert_configured(self.configure(), RUST_RUSTC=self.new / "rustc", RUST_CARGO=self.old / "cargo")

    def test_looks_again_for_programs_that_are_gone(self):
        self.assert_configured(self.configure(), **self.everything_from(self.old, "old-host"))
        shutil.rmtree(self.old)
        self.assert_configured(self.configure(), **self.everything_from(self.new, "new-host"))

    def test_looks_again_when_everything_is_required(self):
        self.assert_configured(self.configure("-DEVERYTHING_REQUIRED=ON"), RUST_RUSTC=self.old / "rustc")
        (self.old / "rustc").unlink()
        self.assert_configured(self.configure(), RUST_RUSTC=self.new / "rustc")

    def test_build_configures_again_when_the_compiler_is_gone(self):
        self.assert_configured(self.configure(), **self.everything_from(self.old, "old-host"))
        shutil.rmtree(self.old)
        self.assert_configured(self.run_cmake("--build", self.build), **self.everything_from(self.new, "new-host"))

    def test_build_configures_again_when_any_program_is_gone(self):
        for variable, program in (
            ("RUST_CARGO", "cargo"),
            ("RUST_RUSTC", "rustc"),
            ("RUSTC_WRAPPER", "sccache"),
            ("CMAKE_C_COMPILER_LAUNCHER", "ccache"),
        ):
            with self.subTest(program=program):
                shutil.rmtree(self.build, ignore_errors=True)
                self.assert_configured(self.configure())
                # The dependencies have to be there as well in what configures an existing build directory.
                self.assert_configured(self.configure())
                (self.old / program).rename(self.root / program)
                self.assert_configured(self.run_cmake("--build", self.build), **{variable: self.new / program})
                (self.root / program).rename(self.old / program)

    def test_settings_follow_a_program_that_the_user_forgets(self):
        self.assert_configured(self.configure(), **self.everything_from(self.old, "old-host"))
        shutil.rmtree(self.old)
        self.assert_configured(
            self.configure("-URUST_RUSTC", "-USCCACHE_PROGRAM", "-UCCACHE_PROGRAM"),
            **self.everything_from(self.new, "new-host"),
        )

    def test_looks_again_for_a_path_that_is_no_program(self):
        for make_unusable in (lambda path: path.chmod(0o644), lambda path: (path.unlink(), path.mkdir())):
            shutil.rmtree(self.build, ignore_errors=True)
            self.assert_configured(self.configure(), RUST_RUSTC=self.old / "rustc")
            make_unusable(self.old / "rustc")
            self.assert_configured(self.configure(), RUST_RUSTC=self.new / "rustc")
            shutil.rmtree(self.old)
            self.old = self.toolchain("old", "old-host")

    def test_does_without_optional_programs_that_are_gone(self):
        self.assert_configured(self.configure(), **self.everything_from(self.old, "old-host"))
        shutil.rmtree(self.old)
        (self.new / "sccache").unlink()
        (self.new / "ccache").unlink()
        self.assert_configured(self.configure(), RUSTC_WRAPPER="", CMAKE_C_COMPILER_LAUNCHER="")

    def test_rejects_a_program_the_user_set_that_does_not_exist(self):
        for variable in ("RUST_CARGO", "RUST_RUSTC", "RUSTC_WRAPPER", "CCACHE_PROGRAM", "CMAKE_C_COMPILER_LAUNCHER"):
            for kind in ("", ":FILEPATH"):
                with self.subTest(variable=variable, kind=kind):
                    shutil.rmtree(self.build, ignore_errors=True)
                    program = self.root / "mine"
                    shutil.copy(self.new / "rustc", program)
                    self.assert_configured(self.configure(f"-D{variable}{kind}={program}"))
                    program.unlink()
                    # The second run has the variable from the cache alone.
                    for _ in range(2):
                        result = self.configure()
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(f"{variable} is set to", result.stderr)

    def test_keeps_a_target_the_user_set(self):
        self.assert_configured(self.configure(), RUST_TARGET_TRIPLE="old-host")
        self.assert_configured(self.configure("-DRUST_TARGET_TRIPLE=mine"), RUST_TARGET_TRIPLE="mine")
        self.assert_configured(self.configure(), RUST_TARGET_TRIPLE="mine")


if __name__ == "__main__":
    unittest.main()
