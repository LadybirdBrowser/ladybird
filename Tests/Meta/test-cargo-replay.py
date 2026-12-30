#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

from pathlib import Path

SOURCE_DIR = Path(os.environ["LADYBIRD_SOURCE_DIR"])
SCRIPTS = SOURCE_DIR / "Meta/CargoReplay"
CARGO = os.environ["RUST_CARGO"]
RUSTC = os.environ["RUST_RUSTC"]

sys.path.insert(0, str(SCRIPTS.parent))

from CargoReplay.record import built_file  # noqa: E402
from CargoReplay.units import unit_key  # noqa: E402

FILES = {
    "Cargo.toml": '[workspace]\nmembers = ["archive", "generated", "tool"]\nresolver = "3"\n',
    "archive/Cargo.toml": """
[package]
name = "archive"
version = "0.1.0"
edition = "2024"
[lib]
crate-type = ["staticlib", "rlib"]
[dependencies]
generated = { path = "../generated" }
""",
    "archive/src/lib.rs": '#[unsafe(no_mangle)]\npub extern "C" fn answer() -> i32 {\n    generated::ANSWER\n}\n',
    "generated/Cargo.toml": '[package]\nname = "generated"\nversion = "0.1.0"\nedition = "2024"\n',
    "generated/build.rs": "fn main() {}\n",
    "generated/src/lib.rs": "pub const ANSWER: i32 = 42;\n",
    "tool/Cargo.toml": '[package]\nname = "tool"\nversion = "0.1.0"\nedition = "2024"\n',
    "tool/src/main.rs": "fn main() {}\n",
}


class TestCargoReplay(unittest.TestCase):
    def replay(self, environment):
        """Has the scripts make the commands of four cargo invocations, and returns what file each output is made of."""
        # NB: A character that JSON and TOML escape differently.
        temporary = tempfile.TemporaryDirectory(suffix="-\U0001f41e")
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name).resolve()
        for name, content in FILES.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(content)
        # NB: In the source directory, where rustup picks the toolchain that rust-toolchain.toml names.
        subprocess.run([CARGO, "generate-lockfile", "--manifest-path", root / "Cargo.toml"], cwd=SOURCE_DIR, check=True)
        version = subprocess.check_output([RUSTC, "-vV"], cwd=SOURCE_DIR, text=True)
        target = re.findall("^host: (.*)$", version, re.M)[0]

        build = root / "build"
        libraries = build / "cargo/build" / target / "release"
        self.target_directory = build / "cargo/build"
        self.outputs = [
            libraries / "libarchive.a",
            libraries / "libgenerated.rlib",
            libraries / "tool",
            build / "cargo/test-binaries/generated/lib-generated",
        ]
        selections = [
            ("archive", "--lib", "--release"),
            ("generated", "--lib", "--release"),
            ("tool", "--bin", "tool", "--release"),
            ("generated", "--profile", "bench", "--lib"),
        ]
        invocations = build / "replay/invocations"
        invocations.mkdir(parents=True)
        for index, (output, (package, *selection)) in enumerate(zip(self.outputs, selections)):
            arguments = [CARGO, "rustc", *selection, f"--target={target}", "--package", package]
            arguments += ["--manifest-path", root / package / "Cargo.toml", "--target-dir", build / "cargo/build"]
            lines = [SOURCE_DIR, output, "env", f"CARGO_BUILD_RUSTC={RUSTC}", "depends", "", "args", *arguments]
            (invocations / f"{index:04}.txt").write_text("\n".join(map(str, lines)) + "\n")

        records = build / "replay/records.jsonl"
        commands = build / "replay/commands"
        for command in (
            [sys.executable, SCRIPTS / "record.py", invocations, records, build],
            [sys.executable, SCRIPTS / "generate.py", records, invocations, f"{commands}.cmake", commands, "driver"],
        ):
            result = subprocess.run(command, env={**os.environ, **environment}, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
        self.records = [json.loads(line) for line in records.read_text().splitlines()]
        return {Path(copy): Path(built) for r in self.records for built, copy in r.get("uplifts") or []}

    def check(self, environment):
        made = self.replay(environment)
        self.assertLessEqual(set(self.outputs), set(made))
        for output, name in zip(self.outputs, (r"libarchive.*\.a", r"libgenerated.*\.rlib", "tool.*", "generated.*")):
            self.assertRegex(made[output].name, f"^{name}$")
            self.assertTrue(made[output].is_relative_to(self.target_directory), made[output])

    def test_makes_every_output(self):
        self.check({})

    def test_records_a_unit_once_for_the_first_invocation_that_needs_it(self):
        self.replay({})
        keys = [unit_key(r) for r in self.records]
        self.assertEqual(len(keys), len(set(keys)))
        # The first two invocations both need the library of "generated", and can run at once.
        invocations = [
            r["invocation"]
            for r in self.records
            if r["kind"] == "rustc" and "link:lib" in r["outputs"] and r["env"]["CARGO_PKG_NAME"] == "generated"
        ]
        self.assertEqual(invocations, [0])
        for r in self.records:
            for output in r.get("outputs", {}).values():
                self.assertTrue(Path(output).is_relative_to(self.target_directory), output)

    def test_reports_an_invocation_that_fails(self):
        with self.assertRaisesRegex(AssertionError, "error: recording `.*` failed"):
            self.replay({"CARGO_BUILD_JOBS": "not a number"})

    def test_makes_every_output_with_a_directory_for_each_unit(self):
        # The layout of the build directory that cargo has from 1.100 on, and as an unstable option before that.
        self.check(
            {
                "__CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS": "nightly",
                "CARGO_UNSTABLE_BUILD_DIR_NEW_LAYOUT": "true",
            }
        )

    def test_makes_every_output_with_a_build_directory_elsewhere(self):
        elsewhere = tempfile.TemporaryDirectory()
        self.addCleanup(elsewhere.cleanup)
        self.check({"CARGO_BUILD_BUILD_DIR": elsewhere.name})
        self.assertEqual(os.listdir(elsewhere.name), [])

    def test_takes_the_requested_artifact_when_a_dependency_finishes_last(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        messages = []
        for package in ("requested", "dependency"):
            library = Path(temporary.name) / f"lib{package}.rlib"
            library.write_text(f"/built/lib{package}-0123.rlib")
            manifest = f"/source/{package}/Cargo.toml"
            messages.append({"reason": "compiler-artifact", "manifest_path": manifest, "filenames": [str(library)]})
        output = "\n".join(map(json.dumps, messages))
        built = built_file(output, "/source/requested/Cargo.toml", "/build/librequested.rlib")
        self.assertEqual(built, "/built/librequested-0123.rlib")

    def test_searches_the_target_directory_first(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        driver = root / "driver"
        subprocess.run([RUSTC, "--edition=2024", SCRIPTS / "driver.rs", "-o", driver], cwd=SOURCE_DIR, check=True)

        built = root / "target/release/build/native/0123/out"
        printed = root / "output.replay"
        printed.write_text(f"cargo::rustc-link-search=/elsewhere\ncargo::rustc-link-search=native={built}\n")
        tag = "c2n_0123456789abcdef"
        arguments = root / "arguments"
        write_arguments = f"import sys; open({str(arguments)!r}, 'w').write(' '.join(sys.argv[1:]))"
        rustc = [sys.executable, "-c", write_arguments, "--out-dir", root / "target/release/build/user/4567/out"]
        subprocess.run(
            [driver, "rustc", "", "", root / "target", f"{tag}={printed}", "--", *rustc, "-L", tag], check=True
        )
        self.assertTrue(arguments.read_text().endswith(f" -L native={built} -L /elsewhere"), arguments.read_text())


if __name__ == "__main__":
    unittest.main()
