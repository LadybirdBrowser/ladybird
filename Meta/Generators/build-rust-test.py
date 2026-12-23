#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# Runs the cargo command that builds a test binary (or an example) of a crate, and copies the binary to where CMake runs
# it from, with a depfile of the sources rustc read for it. cargo leaves test binaries in its deps directory under a
# name with a hash in it, and runs them itself, which the build doesn't: cargo test would build them again its own way.
#
#   build-rust-test.py --output <file> --depfile <file> --target <name> --kind <lib|bin|test|example>
#                      --workspace <directory> -- <cargo>...
#
# rustc names the sources it read relative to the workspace, where cargo runs it.

import argparse
import json
import os
import shutil
import subprocess
import sys

from pathlib import Path


def escape(path):
    return str(path).replace("\\", "\\\\").replace(" ", "\\ ").replace("#", "\\#").replace("$", "$$")


def sources_of(depfile):
    """What rustc's dep-info names as read, without its `# env-dep` notes."""
    text = depfile.read_text().replace("\\\n", " ")
    for line in text.splitlines():
        if line.startswith("#") or ": " not in line:
            continue
        _, _, dependencies = line.partition(": ")
        word = []
        escaped = False
        for character in dependencies + " ":
            if escaped:
                word.append(character)
                escaped = False
            elif character == "\\":
                escaped = True
            elif character.isspace():
                if word:
                    yield "".join(word)
                    word = []
            else:
                word.append(character)


def depfile_of(artifact):
    """The dep-info rustc wrote beside an artifact: foo-hash.d for libfoo-hash.rlib, or the executable's name and .d."""
    candidates = [artifact.with_name(artifact.name + ".d")]
    stem = artifact.name.split(".")[0]
    candidates.append(artifact.with_name(stem.removeprefix("lib") + ".d"))
    return next((candidate for candidate in candidates if candidate.exists()), None)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--depfile", required=True, type=Path)
    parser.add_argument("--target", required=True)
    parser.add_argument("--kind", required=True)
    parser.add_argument("--workspace", required=True, type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    arguments = parser.parse_args()
    command = arguments.command[1:] if arguments.command[:1] == ["--"] else arguments.command

    # NB: cargo still renders the diagnostics to stderr, and only its messages, which say where the binary is, go here.
    process = subprocess.run(command, stdout=subprocess.PIPE, text=True)
    executable = None
    # What every crate of the build read, as the test binary is built from them all, and the test crate's own sources
    # alone would leave it as it was when one of them changes. cargo reports the crates it found it had built as well.
    depfiles = set()
    for line in process.stdout.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            sys.stdout.write(line + "\n")
            continue
        if message.get("reason") != "compiler-artifact":
            continue
        for artifact in message.get("filenames", []):
            if depfile := depfile_of(Path(artifact)):
                depfiles.add(depfile)
        if not message.get("executable"):
            continue
        target = message["target"]
        kinds = set(target["kind"])
        if arguments.kind == "lib":
            # The unit tests of a library, which cargo reports by the kinds of library the crate is.
            matches = bool(kinds & {"lib", "rlib", "staticlib", "cdylib", "dylib", "proc-macro"})
        else:
            matches = arguments.kind in kinds
        if matches and target["name"].replace("-", "_") == arguments.target.replace("-", "_"):
            executable = Path(message["executable"])
    if process.returncode != 0:
        return process.returncode
    if executable is None:
        print(f"error: cargo built no {arguments.kind} {arguments.target} to run", file=sys.stderr)
        return 1

    arguments.output.parent.mkdir(parents=True, exist_ok=True)
    temporary = arguments.output.with_name(arguments.output.name + ".tmp")
    # NB: Not with the binary's time, which is older than what changed when cargo found nothing to build again.
    shutil.copy(executable, temporary)
    os.replace(temporary, arguments.output)

    sources = sorted({str(arguments.workspace / source) for depfile in depfiles for source in sources_of(depfile)})
    arguments.depfile.write_text(
        f"{escape(arguments.output)}: " + " ".join(escape(source) for source in sources) + "\n"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
