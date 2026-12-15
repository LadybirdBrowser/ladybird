#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from __future__ import annotations

import argparse
import json
import math
import os
import pathlib
import re
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time

from typing import NoReturn

DEFAULT_WORKLOADS = ["Speedometer3", "JetStream3"]

MINIMUM_RAW_PROFILES = 3
MINIMUM_TOTAL_COUNT = 1_000_000_000

HELPER_EXIT_TIMEOUT_SECONDS = 30

# The instrumented browser is too slow for the time limit that web-benchmarks sets for each test.
TEST_TIMEOUT_SECONDS = 1200

RUN_TIMEOUT_SECONDS = 7200


def log(message: str) -> None:
    print(f"record-pgo-profile: {message}", flush=True)


def fail(message: str) -> NoReturn:
    print(f"record-pgo-profile: error: {message}", file=sys.stderr, flush=True)
    sys.exit(1)


def exit_for_signal(signal_number: int, frame: object) -> NoReturn:
    sys.exit(128 + signal_number)


def write_wrapper(path: pathlib.Path, executable: pathlib.Path) -> None:
    # Sandboxed processes cannot write their counters.
    path.write_text(f'#!/bin/sh\nexec {shlex.quote(str(executable))} --disable-sandbox "$@"\n')
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def run_processes(build_root: pathlib.Path, session: int) -> list[int]:
    output = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True, check=True).stdout
    prefix = str(build_root) + os.sep
    pids = []
    for line in output.splitlines():
        pid, _, command = line.strip().partition(" ")
        if not command.strip().startswith(prefix):
            continue
        # Orphaned helpers keep the session of the runner, which sets them apart from other runs of the same build.
        try:
            if os.getsid(int(pid)) == session:
                pids.append(int(pid))
        except OSError:
            pass
    return pids


def kill_processes(pids: list[int]) -> None:
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def wait_for_run_processes(build_root: pathlib.Path, session: int) -> None:
    deadline = time.monotonic() + HELPER_EXIT_TIMEOUT_SECONDS
    while (pids := run_processes(build_root, session)) and time.monotonic() < deadline:
        time.sleep(1)
    if not pids:
        return
    log(f"killing {len(pids)} processes that outlived the run: {pids}")
    kill_processes(pids)


def stop_run(build_root: pathlib.Path, runner: subprocess.Popen[bytes]) -> None:
    try:
        os.killpg(runner.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    runner.wait()
    kill_processes(run_processes(build_root, runner.pid))


def profile_summary(llvm_profdata: str, profile: pathlib.Path) -> dict[str, int]:
    output = subprocess.run(
        [llvm_profdata, "show", "--detailed-summary", str(profile)], capture_output=True, text=True, check=True
    ).stdout
    summary = {}
    for key, label in (("functions", "Total functions"), ("total_count", "Total count")):
        match = re.search(rf"^{label}: (\d+)$", output, re.MULTILINE)
        if not match:
            fail(f"llvm-profdata did not report '{label}' for {profile}")
        summary[key] = int(match.group(1))
    return summary


def languages_in_profile(llvm_profdata: str, profile: pathlib.Path) -> set[str]:
    output = subprocess.run(
        [llvm_profdata, "show", "--all-functions", "--covered", str(profile)],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    languages = set()
    for line in output.splitlines():
        name = line.strip().rsplit(";", 1)[-1]
        if name.startswith("_Z"):
            languages.add("C++")
        elif name.startswith("_R"):
            languages.add("Rust")
    return languages


def default_llvm_profdata() -> str:
    # Apple Clang cannot read the profiles of a newer llvm-profdata.
    if sys.platform == "darwin" and shutil.which("xcrun"):
        xcrun = subprocess.run(["xcrun", "--find", "llvm-profdata"], capture_output=True, text=True, check=False)
        if xcrun.returncode == 0:
            return xcrun.stdout.strip()
    return "llvm-profdata"


def run_workload(
    workload: str,
    wrapper: pathlib.Path,
    build_root: pathlib.Path,
    web_benchmarks: pathlib.Path,
    work_dir: pathlib.Path,
    llvm_profdata: str,
) -> tuple[pathlib.Path, dict[str, int]] | None:
    raw_dir = work_dir / "raw" / workload
    if raw_dir.exists():
        shutil.rmtree(raw_dir)
    raw_dir.mkdir(parents=True)
    results = work_dir / f"{workload}.json"
    results.unlink(missing_ok=True)

    # %p keeps the processes apart, and %m adds the counts of processes that get the same PID to one file.
    environment = dict(os.environ, LLVM_PROFILE_FILE=str(raw_dir / "%p-%m.profraw"))
    command = [
        sys.executable,
        str(web_benchmarks / "run.py"),
        "--executable",
        str(wrapper),
        "--benchmarks",
        workload,
        "--iterations",
        "1",
        "--timeout",
        str(TEST_TIMEOUT_SECONDS),
        "--output",
        str(results),
    ]
    log(f"running {workload}")
    start = time.monotonic()
    runner = subprocess.Popen(command, cwd=web_benchmarks, env=environment, start_new_session=True)
    try:
        try:
            returncode = runner.wait(timeout=RUN_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            os.killpg(runner.pid, signal.SIGKILL)
            returncode = runner.wait()
            log(f"{workload} did not finish within {RUN_TIMEOUT_SECONDS} s")
        wait_for_run_processes(build_root, runner.pid)
    except BaseException:
        stop_run(build_root, runner)
        raise
    log(f"{workload} ran for {time.monotonic() - start:.0f} s and exited with {returncode}")

    if returncode != 0 or not results.exists():
        log(f"{workload} did not complete")
        return None
    if workload not in json.loads(results.read_text()):
        log(f"{workload} reported no results")
        return None

    return merge_workload(workload, raw_dir, work_dir / f"{workload}.profdata", llvm_profdata)


def merge_raw_profiles(
    llvm_profdata: str, profile: pathlib.Path, raw_profiles: list[pathlib.Path], failure_mode: str
) -> str | None:
    merge = subprocess.run(
        [llvm_profdata, "merge", f"--failure-mode={failure_mode}", "-o", str(profile), *map(str, raw_profiles)],
        capture_output=True,
        text=True,
        check=False,
    )
    for line in merge.stderr.splitlines():
        log(f"llvm-profdata: {line}")
    if merge.returncode != 0:
        return None
    return merge.stderr


def merge_workload(
    workload: str, raw_dir: pathlib.Path, profile: pathlib.Path, llvm_profdata: str
) -> tuple[pathlib.Path, dict[str, int]] | None:
    raw_profiles = sorted(raw_dir.glob("*.profraw"))
    # The merge skips empty files without a word.
    empty_profiles = [raw_profile for raw_profile in raw_profiles if raw_profile.stat().st_size == 0]
    if empty_profiles:
        log(f"{workload} left {len(empty_profiles)} empty raw profiles")
        raw_profiles = [raw_profile for raw_profile in raw_profiles if raw_profile not in empty_profiles]

    # The first 16 bytes of a raw profile hold its magic number and format version.
    headers = set()
    for raw_profile in raw_profiles:
        with raw_profile.open("rb") as file:
            if len(header := file.read(16)) == 16:
                headers.add(header)
    if len(headers) > 1:
        fail(f"the raw profiles of {workload} come in different formats, so the toolchain writes incompatible profiles")

    diagnostics = merge_raw_profiles(llvm_profdata, profile, raw_profiles, "all")
    if diagnostics is None:
        log(f"merging the raw profiles of {workload} failed")
        return None
    # The merge keeps what it can read of an incomplete file, so a second merge leaves out the files it reports.
    incomplete_profiles = [raw_profile for raw_profile in raw_profiles if str(raw_profile) in diagnostics]
    if incomplete_profiles:
        log(f"{workload} left {len(incomplete_profiles)} incomplete raw profiles")
        raw_profiles = [raw_profile for raw_profile in raw_profiles if raw_profile not in incomplete_profiles]
        if raw_profiles and merge_raw_profiles(llvm_profdata, profile, raw_profiles, "any") is None:
            log(f"merging the complete raw profiles of {workload} failed")
            return None
    if len(raw_profiles) < MINIMUM_RAW_PROFILES:
        log(f"{workload} wrote {len(raw_profiles)} usable raw profiles, fewer than {MINIMUM_RAW_PROFILES}")
        return None
    summary = profile_summary(llvm_profdata, profile)
    log(
        f"{workload}: {len(raw_profiles)} raw profiles, {summary['functions']} functions, "
        f"count {summary['total_count']}"
    )
    if summary["total_count"] < MINIMUM_TOTAL_COUNT:
        log(f"{workload} recorded a total count below {MINIMUM_TOTAL_COUNT}")
        return None
    if missing_languages := {"C++", "Rust"} - languages_in_profile(llvm_profdata, profile):
        log(f"{workload} recorded no counts for its {' or '.join(sorted(missing_languages))} code")
        return None
    return profile, summary


def weights_for(totals: list[int]) -> list[int]:
    # Equal totals keep the tight loops of one workload from making the code of the others look cold.
    largest = max(totals)
    weights = [max(1, min(1000, round(largest / total))) for total in totals]
    divisor = math.gcd(*weights)
    return [weight // divisor for weight in weights]


def main() -> None:
    parser = argparse.ArgumentParser(description="Record the profile for a profile-guided optimization build")
    parser.add_argument("--executable", required=True, type=pathlib.Path, help="The instrumented ladybird executable")
    parser.add_argument("--web-benchmarks", required=True, type=pathlib.Path, help="A web-benchmarks checkout")
    parser.add_argument(
        "--llvm-profdata", help="llvm-profdata of the compiler's LLVM version, by default that of Xcode on macOS"
    )
    parser.add_argument("--output", required=True, type=pathlib.Path, help="Where to write the merged profile")
    parser.add_argument(
        "--workloads", default=",".join(DEFAULT_WORKLOADS), help="Comma-separated web-benchmarks suites"
    )
    parser.add_argument("--attempts", type=int, default=2, help="How many times to try each workload")
    parser.add_argument("--work-dir", type=pathlib.Path, help="Where to keep the raw profiles and results")
    args = parser.parse_args()

    # SIGTERM's default action would skip the cleanup that stops a run.
    signal.signal(signal.SIGTERM, exit_for_signal)

    executable = args.executable.resolve()
    if not executable.is_file():
        fail(f"{executable} does not exist")
    web_benchmarks = args.web_benchmarks.resolve()
    if not (web_benchmarks / "run.py").is_file():
        fail(f"{web_benchmarks} is not a web-benchmarks checkout")
    llvm_profdata = args.llvm_profdata or default_llvm_profdata()
    if not shutil.which(llvm_profdata):
        fail(f"{llvm_profdata} was not found")

    # Every process of the build lives in the directory above bin/ or libexec/, or inside the app bundle on macOS.
    build_root = executable.parent.parent
    for parent in executable.parents:
        if parent.suffix == ".app":
            build_root = parent
            break

    # Workload names become paths in the work directory.
    workloads = args.workloads.split(",")
    for workload in workloads:
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", workload):
            fail(f"'{workload}' is not the name of a web-benchmarks suite")
    if len(set(workloads)) != len(workloads):
        fail("each workload can be named only once")

    work_dir = (args.work_dir or pathlib.Path(tempfile.mkdtemp(prefix="pgo-training-"))).resolve()
    work_dir.mkdir(parents=True, exist_ok=True)
    # A directory of its own keeps the wrapper from replacing the executable.
    wrapper = pathlib.Path(tempfile.mkdtemp(prefix="wrapper-", dir=work_dir)) / "ladybird"
    write_wrapper(wrapper, executable)
    log(f"keeping raw profiles and results in {work_dir}")

    profiles = []
    totals = []
    for workload in workloads:
        for attempt in range(1, args.attempts + 1):
            if result := run_workload(workload, wrapper, build_root, web_benchmarks, work_dir, llvm_profdata):
                profiles.append(result[0])
                totals.append(result[1]["total_count"])
                break
            if attempt < args.attempts:
                log(f"trying {workload} again")
        else:
            fail(f"{workload} failed {args.attempts} times")

    weights = weights_for(totals)
    for workload, total, weight in zip(workloads, totals, weights):
        log(f"{workload}: total count {total}, weight {weight}")

    args.output.parent.mkdir(parents=True, exist_ok=True)
    command = [llvm_profdata, "merge", "--failure-mode=any", "-o", str(args.output)]
    command += [f"--weighted-input={weight},{profile}" for weight, profile in zip(weights, profiles)]
    subprocess.run(command, check=True)
    summary = profile_summary(llvm_profdata, args.output)
    log(f"wrote {args.output}: {summary['functions']} functions, total count {summary['total_count']}")


if __name__ == "__main__":
    main()
