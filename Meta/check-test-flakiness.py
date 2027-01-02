#!/usr/bin/env python3

import argparse
import hashlib
import itertools
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from dataclasses import dataclass
from dataclasses import field
from pathlib import Path
from typing import Optional

TEST_ROOT_RELATIVE = Path("Tests")
WEB_TEST_ROOT_RELATIVE = TEST_ROOT_RELATIVE / "LibWeb"
# CI uploads the test-dumps directory of test-web as an artifact.
FAILED_RUNS_RELATIVE = WEB_TEST_ROOT_RELATIVE / "test-web" / "test-dumps" / "flakiness-failures"
CGROUP_ROOT = Path("/sys/fs/cgroup")
HARNESS_STATUS_POLL_INTERVAL_SECONDS = 0.1
MAXIMUM_REPORTED_DIFFS = 5
MAXIMUM_REPORTED_DIFF_LINES = 10
MAXIMUM_REPORTED_LINE_LENGTH = 200
UNREADABLE_RESULTS = "No results.js that can be read"
# test-web runs the tests in these directories only with the option.
WEB_TEST_OPTIONS = {
    "Text/input/WebExtensions/": "--run-extension-tests",
    "Text/input/snapshot/": "--run-page-snapshot-tests",
}
# Programs beside test-web run the tests in these directories.
WEB_TEST_PROGRAMS = {
    "PageSnapshots/": "test-page-snapshots",
}
MEMORY_POLL_INTERVAL_SECONDS = 0.25
PROCESS_TERMINATION_TIMEOUT_SECONDS = 5
SUITE_LIST_TIMEOUT_SECONDS = 60
# The rest leaves room for runs that use more memory than the ones measured.
SUITE_MEMORY_SHARE = 0.75
WEB_DRY_RUN_TIMEOUT_SECONDS = 300


@dataclass
class LevelResult:
    level: int
    repeat: int
    runs: Optional[int]
    failures: int
    timed_out: bool = False
    error: Optional[str] = None


@dataclass
class CandidateReport:
    name: str
    levels: list = field(default_factory=list)
    lowered: bool = False

    def status(self):
        if any(level.error for level in self.levels):
            return "error"
        if any(level.timed_out for level in self.levels):
            return "timeout"
        total_failures = sum(level.failures for level in self.levels)
        if total_failures == 0:
            return "reliable"
        known_passes = sum(level.runs - level.failures for level in self.levels if level.runs is not None)
        return "flaky" if known_passes > 0 else "fail"


def log(message):
    print(message, file=sys.stderr, flush=True)


def run_git(repo_root, *args):
    return subprocess.run(
        ["git", "-C", str(repo_root), *args],
        check=True,
        capture_output=True,
        text=True,
    ).stdout


def run_git_paths(repo_root, *args):
    output = subprocess.run(["git", "-C", str(repo_root), *args], check=True, capture_output=True).stdout
    return [os.fsdecode(record) for record in output.split(b"\0") if record]


class DeadlineReached(Exception):
    pass


def remaining_seconds(deadline):
    return None if deadline is None else max(deadline - time.monotonic(), 0)


# Like subprocess.run() with captured output, but a process that runs out of time gets SIGTERM before SIGKILL, so that
# a test-web can tear down its fixtures.
def run_before_deadline(command, deadline, timeout=None, check=False, **kwargs):
    remaining = remaining_seconds(deadline)
    if remaining == 0:
        raise DeadlineReached
    deadline_comes_first = remaining is not None and (timeout is None or remaining < timeout)
    process = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True, **kwargs
    )
    try:
        stdout, stderr = process.communicate(timeout=remaining if deadline_comes_first else timeout)
    except subprocess.TimeoutExpired:
        terminate_process(process)
        if deadline_comes_first:
            raise DeadlineReached from None
        raise
    except BaseException:
        terminate_process(process)
        raise
    if check and process.returncode != 0:
        raise subprocess.CalledProcessError(process.returncode, command, stdout, stderr)
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def install_signal_handlers():
    def handle_termination(signum, _frame):
        log(f"Received signal {signum}: cleaning up...")
        sys.exit(128 + signum)

    signal.signal(signal.SIGINT, handle_termination)
    signal.signal(signal.SIGTERM, handle_termination)


def remove_worktree(repo_root, worktree_path):
    try:
        records = run_git_paths(repo_root, "worktree", "list", "--porcelain", "-z")
        registered = [Path(record.removeprefix("worktree ")) for record in records if record.startswith("worktree ")]
        if Path(worktree_path) not in registered:
            return
        run_git(repo_root, "worktree", "remove", "--force", "--force", str(worktree_path))
        return
    except (subprocess.CalledProcessError, OSError) as error:
        log(f"Warning: could not remove the worktree at {worktree_path}: {error}")

    shutil.rmtree(worktree_path, ignore_errors=True)

    try:
        run_git(repo_root, "worktree", "prune")
    except (subprocess.CalledProcessError, OSError):
        pass


def stop_process_group(process, force=False):
    if os.name == "nt":
        if process.poll() is None:
            process.kill()
        return
    try:
        os.killpg(process.pid, signal.SIGKILL if force else signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        pass


def terminate_process(process):
    # Members of the process group can outlive its leader, so the group is killed once the leader has exited.
    stop_process_group(process)
    try:
        process.communicate(timeout=PROCESS_TERMINATION_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        stop_process_group(process, force=True)
        try:
            process.communicate(timeout=PROCESS_TERMINATION_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            # A process outside the group still holds the output pipes open.
            process.wait()
        return
    stop_process_group(process, force=True)


def changed_test_files(repo_root, base_ref):
    test_root = TEST_ROOT_RELATIVE.as_posix()
    changed = run_git_paths(repo_root, "diff", "--name-only", "-z", "--no-renames", base_ref, "--", test_root)
    untracked = run_git_paths(repo_root, "ls-files", "--others", "--exclude-standard", "-z", "--", test_root)
    return changed + untracked


def is_suite_source(path):
    return "?" not in path and path.endswith(".cpp")


def parse_dry_run_output(output):
    tests = set()
    for line in output.splitlines():
        match = re.match(r"^\d+/\d+:\s+(.+)$", line.strip())
        if match:
            tests.add(match.group(1).strip())
    return tests


def web_test_binary(args, test):
    for directory, program in WEB_TEST_PROGRAMS.items():
        if test.startswith(directory):
            return args.test_web_binary.with_stem(program)
    return args.test_web_binary


# Returns the programs beside test-web that have tests in the directories of the paths.
def find_other_web_test_binaries(args, web_paths):
    paths = [normalize_requested_test_path(args.source_dir, path) for path in web_paths]
    return [
        web_test_binary(args, directory)
        for directory in WEB_TEST_PROGRAMS
        if any(not path or f"{path}/".startswith(directory) for path in paths)
    ]


def dry_run_web_tests(args, test_root, results_dir, deadline):
    tests = list_web_tests(args, args.test_web_binary, test_root, results_dir, deadline)
    for option in WEB_TEST_OPTIONS.values():
        option_results_dir = results_dir.with_name(results_dir.name + option)
        tests |= list_web_tests(args, args.test_web_binary, test_root, option_results_dir, deadline, option)
    for binary in args.other_web_test_binaries:
        binary_results_dir = results_dir.with_name(f"{results_dir.name}-{binary.stem}")
        tests |= list_web_tests(args, binary, test_root, binary_results_dir, deadline)
    return tests


def list_web_tests(args, binary, test_root, results_dir, deadline, *options):
    command = [
        str(binary),
        *options,
        "--dry-run",
        "--test-path",
        str(test_root),
        "--python-executable",
        args.python_executable,
        "--results-dir",
        str(results_dir),
    ]
    environment = None
    if os.name == "nt":
        # On Windows, test-web keeps its fixture files in TEMP, which a dry run cut off by the deadline leaves behind.
        temp_dir = results_dir.with_name(f"{results_dir.name}-temp")
        temp_dir.mkdir(parents=True, exist_ok=True)
        environment = dict(os.environ, TEMP=str(temp_dir))
    completed = run_before_deadline(
        command, deadline, WEB_DRY_RUN_TIMEOUT_SECONDS, env=environment, text=True, errors="replace"
    )
    if completed.returncode != 0:
        log(completed.stdout)
        log(completed.stderr)
        raise RuntimeError(f"{binary.stem} --dry-run failed for {test_root} (exit {completed.returncode})")
    return parse_dry_run_output(completed.stdout)


def find_modified_web_tests(changed_files, pr_tests):
    tests_by_input_path = {}
    for test in pr_tests:
        tests_by_input_path.setdefault(test.partition("?")[0], set()).add(test)

    prefix = WEB_TEST_ROOT_RELATIVE.as_posix() + "/"
    modified_tests = set()
    for path in changed_files:
        if path.startswith(prefix):
            modified_tests.update(tests_by_input_path.get(path[len(prefix) :], ()))
    return modified_tests


def discover_changed_web_tests(args, changed_files, scratch_dir, deadline):
    base_worktree = scratch_dir / "base-worktree"
    try:
        log(f"Adding base worktree for {args.base_ref}...")
        run_before_deadline(
            ["git", "-C", str(args.source_dir), "worktree", "add", "--detach", str(base_worktree), args.base_ref],
            deadline,
            check=True,
            text=True,
        )

        working_tree_test_root = args.source_dir / WEB_TEST_ROOT_RELATIVE
        log(f"Discovering tests in working tree ({working_tree_test_root})...")
        pr_tests = dry_run_web_tests(args, working_tree_test_root, scratch_dir / "dry-run-pr", deadline)
        log(f"  {len(pr_tests)} tests discovered.")

        log(f"Discovering tests in base revision ({args.base_ref})...")
        base_tests = dry_run_web_tests(
            args, base_worktree / WEB_TEST_ROOT_RELATIVE, scratch_dir / "dry-run-base", deadline
        )
        log(f"  {len(base_tests)} tests discovered.")
    finally:
        remove_worktree(args.source_dir, base_worktree)

    new_tests = pr_tests - base_tests
    modified_tests = find_modified_web_tests(changed_files, pr_tests) - new_tests
    log(f"  {len(new_tests)} new and {len(modified_tests)} modified test(s) found.")

    return sorted(new_tests) + sorted(modified_tests)


def normalize_requested_test_path(repo_root, requested_path):
    path, separator, query = requested_path.partition("?")
    path = path.replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]

    test_root = (repo_root / WEB_TEST_ROOT_RELATIVE).resolve()
    requested = Path(path)
    if requested.is_absolute():
        try:
            path = requested.resolve().relative_to(test_root).as_posix()
        except ValueError:
            pass
    else:
        prefix = WEB_TEST_ROOT_RELATIVE.as_posix() + "/"
        if path.startswith(prefix):
            path = path[len(prefix) :]
        elif path == WEB_TEST_ROOT_RELATIVE.as_posix():
            path = ""

    return path.rstrip("/") + separator + query


def discover_requested_web_tests(args, requested_paths, scratch_dir, deadline):
    test_root = args.source_dir / WEB_TEST_ROOT_RELATIVE
    log(f"Discovering tests in working tree ({test_root})...")
    discovered_tests = dry_run_web_tests(args, test_root, scratch_dir / "dry-run-requested", deadline)
    log(f"  {len(discovered_tests)} tests discovered.")

    candidates = set()
    all_paths_matched = True
    for requested_path in requested_paths:
        normalized_path = normalize_requested_test_path(args.source_dir, requested_path)
        base_path, separator, _query = normalized_path.partition("?")
        if separator:
            matches = {normalized_path} & discovered_tests
        else:
            matches = {
                test
                for test in discovered_tests
                if not base_path
                or test.partition("?")[0] == base_path
                or test.partition("?")[0].startswith(base_path + "/")
            }
        if matches:
            candidates.update(matches)
        else:
            log(f"Error: no tests matched requested path: {requested_path}")
            all_paths_matched = False

    if not all_paths_matched:
        return None

    log(f"  {len(candidates)} requested test(s) found.")
    return sorted(candidates)


def load_results(results_js_path):
    try:
        text = results_js_path.read_text(encoding="utf-8")
        # FIXME: Having a results json file would be preferable to this approach.
        text = re.sub(r"^\s*const\s+RESULTS_DATA\s*=\s*", "", text).strip().rstrip(";").strip()
        results = json.loads(text)
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(results, dict):
        return None
    tests = results.get("tests", [])
    if not isinstance(tests, list) or not all(isinstance(test, dict) for test in tests):
        return None
    return results


def harness_status_count(harness_status_path, name):
    try:
        status = harness_status_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None

    match = re.search(rf"^{name}:\s+(\d+)\b", status, re.MULTILINE)
    return None if match is None else int(match.group(1))


def harness_status_completed_runs(harness_status_path, repeat):
    try:
        status = harness_status_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None

    # The counts cover every test that the filter selected, so a partial count is only used if it selected nothing else.
    match = re.search(r"^completed:\s+(\d+)/(\d+)\b", status, re.MULTILINE)
    if match is None:
        return None
    completed, total = int(match.group(1)), int(match.group(2))
    if completed == total:
        return repeat
    return completed if total == repeat else None


def harness_status_has_timeout(harness_status_path):
    return (harness_status_count(harness_status_path, "timeout") or 0) > 0


def read_harness_status(harness_status_path):
    try:
        return harness_status_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None


def first_differing_lines(diff_path):
    differing_lines = []
    try:
        with diff_path.open(encoding="utf-8", errors="replace") as diff:
            # The first two lines name the files.
            for line in itertools.islice(diff, 2, None):
                if line.startswith(("-", "+")):
                    differing_lines.append(line.rstrip("\n")[:MAXIMUM_REPORTED_LINE_LENGTH])
                    if len(differing_lines) == MAXIMUM_REPORTED_DIFF_LINES:
                        break
    except OSError:
        pass
    return tuple(differing_lines)


# Returns lines that say how each run failed, with the runs that failed alike taken together.
def describe_failed_runs(results_dir, failed_entries):
    runs_by_failure = {}
    for entry in failed_entries:
        name = entry.get("name", "")
        result = str(entry.get("result"))
        if "pixelErrors" in entry:
            result += f" with {entry['pixelErrors']} wrong pixels, off by up to {entry.get('maxChannelDiff')}"
        run = re.match(r"run-(\d+)/", name)
        failure = (result, first_differing_lines(results_dir / f"{name}.diff.txt"))
        runs_by_failure.setdefault(failure, []).append(int(run.group(1)) if run else 1)

    description = []
    reported_diffs = 0
    for (result, differing_lines), runs in sorted(runs_by_failure.items(), key=lambda item: min(item[1])):
        description.append(f"{result} in run {', '.join(map(str, sorted(runs)))}")
        if differing_lines and reported_diffs < MAXIMUM_REPORTED_DIFFS:
            description += [f"  {line}" for line in differing_lines]
            reported_diffs += 1
    return description


@dataclass
class WebTest:
    name: str
    args: argparse.Namespace
    results_root: Path

    @property
    def repeat(self):
        return self.args.repeat

    def output_path(self, level, stream):
        return self.results_root / f"j{level}.{stream}.txt"

    def read_output(self, level, stream):
        return self.output_path(level, stream).read_text(encoding="utf-8", errors="replace")

    def keep_results(self, level, results_dir, description):
        directory_name = re.sub(r"[^A-Za-z0-9._-]+", "_", self.name)[:150]
        digest = hashlib.sha256(self.name.encode()).hexdigest()[:8]
        kept_dir = self.args.build_dir / FAILED_RUNS_RELATIVE / f"{directory_name}-{digest}-j{level}"
        try:
            shutil.rmtree(kept_dir, ignore_errors=True)
            kept_dir.mkdir(parents=True)
            for stream in ("stdout", "stderr"):
                (kept_dir / f"test-web.{stream}.txt").write_text(self.read_output(level, stream), encoding="utf-8")
            if results_dir.exists():
                shutil.copytree(results_dir, kept_dir, dirs_exist_ok=True)
        except OSError as error:
            log(f"  {self.name} at -j{level}: results could not be kept: {error}")
        else:
            log(f"  {self.name} at -j{level}: results kept in {kept_dir}")
        for line in description:
            log(f"    {line}")

    def keep_interrupted_run(self, level, results_dir, reason):
        results = load_results(results_dir / "results.js")
        description = [reason, *(read_harness_status(results_dir / "harness-status.txt") or "").splitlines()]
        if results is None:
            description.append(UNREADABLE_RESULTS)
        else:
            description += describe_failed_runs(results_dir, list(self.failed_entries(results)))
        self.keep_results(level, results_dir, description)

    def failed_entries(self, results):
        # The results name a variant with an @ where the test name has a ?.
        result_name = self.name.replace("?", "@", 1)
        for entry in results.get("tests", []):
            if entry.get("result") == "Skipped":
                continue
            name = re.sub(r"^run-\d+/", "", entry.get("name", ""))
            if name == result_name or ("?" not in self.name and name.startswith(result_name + "@")):
                yield entry

    def run(self, level, deadline):
        results_dir = self.results_root / f"j{level}"
        binary = web_test_binary(self.args, self.name)
        command = [
            str(binary),
            "--test-path",
            str(self.args.source_dir / WEB_TEST_ROOT_RELATIVE),
            "--filter",
            self.name,
            "--repeat",
            str(self.repeat),
            "--test-concurrency",
            str(level),
            "--per-test-timeout",
            str(self.args.per_test_timeout),
            "--python-executable",
            self.args.python_executable,
            "--results-dir",
            str(results_dir),
        ]
        command += [option for directory, option in WEB_TEST_OPTIONS.items() if self.name.startswith(directory)]

        remaining = None if deadline is None else deadline - time.monotonic()
        if remaining is not None and remaining <= 0:
            return None

        # The output goes to files, since a process that outlives test-web can keep a pipe open.
        self.results_root.mkdir(parents=True, exist_ok=True)
        with open(self.output_path(level, "stdout"), "wb") as stdout:
            with open(self.output_path(level, "stderr"), "wb") as stderr:
                process = subprocess.Popen(command, stdout=stdout, stderr=stderr, start_new_session=True)
        detected_timeout = False
        status_at_timeout = None
        stopped_by_deadline = False
        try:
            while True:
                remaining = None if deadline is None else deadline - time.monotonic()
                if remaining is not None and remaining <= 0:
                    terminate_process(process)
                    stopped_by_deadline = True
                    break

                poll_timeout = HARNESS_STATUS_POLL_INTERVAL_SECONDS
                if remaining is not None:
                    poll_timeout = min(poll_timeout, remaining)

                try:
                    process.wait(timeout=poll_timeout)
                    break
                except subprocess.TimeoutExpired:
                    if harness_status_has_timeout(results_dir / "harness-status.txt"):
                        detected_timeout = True
                        status_at_timeout = read_harness_status(results_dir / "harness-status.txt")
                        terminate_process(process)
                        break
        except BaseException:
            if process.returncode is None:
                terminate_process(process)
                self.keep_interrupted_run(level, results_dir, "Stopped along with the check")
            else:
                stop_process_group(process, force=True)
            raise

        if stopped_by_deadline:
            log(f"  {self.name} at -j{level}: deadline reached, skipped.")
            self.keep_interrupted_run(level, results_dir, "Stopped by the deadline")
            return None

        runs = harness_status_completed_runs(results_dir / "harness-status.txt", self.repeat)

        results_path = results_dir / "results.js"
        results = load_results(results_path)
        if results is None:
            if detected_timeout:
                description = ["Timeout", *(status_at_timeout or "").splitlines()]
                self.keep_results(level, results_dir, description)
                return LevelResult(level=level, repeat=self.repeat, runs=None, failures=1, timed_out=True)
            log(self.read_output(level, "stdout"))
            log(self.read_output(level, "stderr"))
            self.keep_results(level, results_dir, [UNREADABLE_RESULTS])
            raise RuntimeError(f"Could not parse {results_path} for {self.name} at -j{level}")

        failed_entries = list(self.failed_entries(results))
        timed_out = detected_timeout or any(entry.get("result") == "Timeout" for entry in failed_entries)
        if failed_entries or timed_out:
            description = describe_failed_runs(results_dir, failed_entries)
            if timed_out:
                status = status_at_timeout or read_harness_status(results_dir / "harness-status.txt")
                description += (status or "").splitlines()
            self.keep_results(level, results_dir, description)
        elif process.returncode != 0 and all(entry.get("result") == "Skipped" for entry in results.get("tests", [])):
            description = [f"{binary.stem} exited with status {process.returncode}, although no run failed"]
            self.keep_results(level, results_dir, description)
        return LevelResult(
            level=level, repeat=self.repeat, runs=runs, failures=len(failed_entries), timed_out=timed_out
        )


# Returns the directories of this process's cgroup and its ancestors, since a limit on any of them applies.
def own_cgroups():
    try:
        lines = Path("/proc/self/cgroup").read_text().splitlines()
    except OSError:
        return []
    for line in lines:
        if line.startswith("0::/"):
            path = Path(line.removeprefix("0::/"))
            return [CGROUP_ROOT / ancestor for ancestor in (path, *path.parents)]
    return []


# Returns how many bytes macOS can hand out without compressing or swapping anything: its free, file-backed, and purgeable
# pages. Its inactive pages don't count, since they include memory that processes still hold.
def macos_available_memory():
    names = ("vm.pagesize", "vm.page_free_count", "vm.page_pageable_external_count", "vm.page_purgeable_count")
    try:
        output = subprocess.run(["/usr/sbin/sysctl", "-n", *names], capture_output=True, check=True, text=True).stdout
        page_size, free, file_backed, purgeable = map(int, output.split())
    except (OSError, subprocess.SubprocessError, ValueError):
        return None
    return page_size * (free + file_backed + purgeable)


# Returns how many bytes of memory processes can still use before the machine swaps, or None where that isn't known.
def available_memory():
    if sys.platform == "darwin":
        return macos_available_memory()
    try:
        meminfo = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
        available = int(meminfo["MemAvailable"].split()[0]) * 1024
    except (OSError, KeyError, ValueError):
        return None
    for cgroup in own_cgroups():
        try:
            limit = int((cgroup / "memory.max").read_text())
            used = int((cgroup / "memory.current").read_text())
            statistics = dict(line.split() for line in (cgroup / "memory.stat").read_text().splitlines())
            file_cache = int(statistics["active_file"]) + int(statistics["inactive_file"])
        except (OSError, KeyError, ValueError):
            # A cgroup without a limit has "max" in its memory.max.
            continue
        available = min(available, limit - used + file_cache)
    return max(available, 0)


# Yields a function that returns the largest drop in available memory since the start, or None where that isn't known.
@contextmanager
def measure_memory_use():
    initial = available_memory()
    if initial is None:
        yield lambda: None
        return
    highest = initial
    largest_drop = 0
    stopped = threading.Event()

    def poll():
        nonlocal highest, largest_drop
        while not stopped.wait(MEMORY_POLL_INTERVAL_SECONDS):
            available = available_memory()
            if available is not None:
                highest = max(highest, available)
                largest_drop = max(largest_drop, highest - available)

    poller = threading.Thread(target=poll)
    poller.start()
    try:
        yield lambda: largest_drop
    finally:
        stopped.set()
        poller.join()


@dataclass
class Suite:
    suite_name: str
    executable: str
    working_directory: str
    environment: dict
    args: argparse.Namespace
    memory_per_run: Optional[int] = None

    @property
    def name(self):
        return f"{Path(self.executable).name} --suite {self.suite_name}"

    @property
    def repeat(self):
        return self.args.suite_repeat

    def level_that_fits_in_memory(self, level):
        available = available_memory()
        if available is None or not self.memory_per_run:
            return level
        # A single run at a time wouldn't find the failures that only happen in parallel.
        fitting_level = min(max(int(available * SUITE_MEMORY_SHARE / self.memory_per_run), 2), level)
        log(
            f"  {self.name}: a run at -j1 used up to {self.memory_per_run // 1024**2} MiB, and "
            f"{available // 1024**2} MiB is available, so "
            + (f"-j{level} fits." if fitting_level == level else f"lowering -j{level} to -j{fitting_level}.")
        )
        return fitting_level

    def run(self, level, deadline):
        if level == 1:
            with measure_memory_use() as memory_used:
                result = self.run_at_level(level, deadline)
                self.memory_per_run = memory_used()
            return result
        return self.run_at_level(level, deadline)

    def run_at_level(self, level, deadline):
        if deadline is not None and time.monotonic() >= deadline:
            return None

        lock = threading.Lock()
        processes = []
        stopping = False

        with tempfile.TemporaryDirectory(prefix="flaky-suite-runs-") as logs_dir:
            log_paths = [Path(logs_dir) / f"run-{index}.log" for index in range(self.repeat)]

            # Returns whether the run failed and whether it timed out, or None if the deadline cut it off. The output
            # goes to a file, since a pipe that nobody reads would block a run that prints a lot.
            def run_once(index):
                with open(log_paths[index], "wb") as output:
                    with lock:
                        if stopping or (deadline is not None and time.monotonic() >= deadline):
                            return None
                        process = subprocess.Popen(
                            [self.executable, "--suite", self.suite_name],
                            cwd=self.working_directory,
                            env=self.environment,
                            stdout=output,
                            stderr=subprocess.STDOUT,
                            start_new_session=True,
                        )
                        processes.append(process)
                    timeout = self.args.per_suite_timeout
                    cut_off_by_deadline = False
                    if deadline is not None and deadline - time.monotonic() < timeout:
                        timeout = max(deadline - time.monotonic(), 0)
                        cut_off_by_deadline = True
                    timed_out = False
                    try:
                        process.wait(timeout=timeout)
                    except subprocess.TimeoutExpired:
                        if process.poll() is None:
                            terminate_process(process)
                            if cut_off_by_deadline:
                                return None
                            timed_out = True
                    finally:
                        with lock:
                            stop_process_group(process, force=True)
                            processes.remove(process)
                    return timed_out or process.returncode != 0, timed_out

            with ThreadPoolExecutor(max_workers=level) as pool:
                try:
                    runs = list(pool.map(run_once, range(self.repeat)))
                except BaseException:
                    with lock:
                        stopping = True
                        for process in processes:
                            stop_process_group(process, force=True)
                    raise

            finished_runs = [run for run in runs if run is not None]
            failed_indices = [index for index, run in enumerate(runs) if run is not None and run[0]]
            if not finished_runs:
                log(f"  {self.name} at -j{level}: deadline reached, skipped.")
                return None
            if len(finished_runs) < self.repeat:
                log(f"  {self.name} at -j{level}: deadline reached after {len(finished_runs)} of {self.repeat} runs.")
            if failed_indices:
                log(f"  Output of the first failing run of {self.name} at -j{level}:")
                log(log_paths[failed_indices[0]].read_bytes().decode(errors="replace"))
            return LevelResult(
                level=level,
                repeat=self.repeat,
                runs=len(finished_runs),
                failures=len(failed_indices),
                timed_out=any(timed_out for _, timed_out in finished_runs),
            )


def ctest_executables(build_dir, deadline):
    completed = run_before_deadline(
        ["ctest", "--test-dir", str(build_dir), "--show-only=json-v1"],
        deadline,
        check=True,
        text=True,
    )
    for test in json.loads(completed.stdout).get("tests", []):
        # A LibTest executable runs all of its suites when it is given no arguments. A test that is not built has no
        # command.
        command = test.get("command")
        if command is not None and len(command) != 1:
            continue
        properties = {entry["name"]: entry["value"] for entry in test.get("properties", [])}
        environment = dict(os.environ)
        for assignment in properties.get("ENVIRONMENT", []):
            name, _, value = assignment.partition("=")
            environment[name] = value
        for modification in properties.get("ENVIRONMENT_MODIFICATION", []):
            name, _, action = modification.partition("=")
            operation, _, value = action.partition(":")
            if operation == "string_append":
                environment[name] = environment.get(name, "") + value
        working_directory = properties.get("WORKING_DIRECTORY", str(build_dir))
        yield test.get("name"), None if command is None else command[0], working_directory, environment


def list_suite_names(executable, working_directory, environment, deadline):
    try:
        completed = run_before_deadline(
            [executable, "--list"],
            deadline,
            SUITE_LIST_TIMEOUT_SECONDS,
            cwd=working_directory,
            env=environment,
            text=True,
            errors="replace",
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        log(f"Error: could not list the cases of {executable}: {error}")
        return None
    lines = completed.stdout.splitlines()
    if completed.returncode != 0 or not lines or not lines[0].startswith("Available cases for"):
        log(f"Error: could not list the cases of {executable} (exit {completed.returncode}):")
        log(completed.stdout + completed.stderr)
        return None
    return {line.strip().partition("::")[0] for line in lines[1:]}


# Returns the suites named after the sources, the sources without a suite, descriptions of the searches that could not
# be made, and whether discovery failed.
def find_suites(args, sources, deadline):
    # A source can be built into more than one executable, so each executable in a directory that holds it is asked.
    suites = {}
    matched_sources = set()
    unsearched = []
    unsearched_sources = set()
    failed_sources = set()
    try:
        executables = list(ctest_executables(args.build_dir, deadline))
    except DeadlineReached:
        return [], [], [os.path.relpath(source, args.source_dir) for source in sources], False
    except (OSError, subprocess.CalledProcessError, json.JSONDecodeError) as error:
        log(f"Error: could not list the ctest tests of {args.build_dir}: {error}")
        return [], [], [], True
    if not executables:
        log(f"Error: {args.build_dir} has no ctest tests")
        return [], [], [], True
    for name, executable, working_directory, environment in executables:
        working_directory_path = Path(working_directory).resolve()
        candidate_sources = [source for source in sources if source.is_relative_to(working_directory_path)]
        if not candidate_sources:
            continue
        if executable is None:
            unsearched_sources.update(candidate_sources)
            unsearched += [
                f"{os.path.relpath(source, args.source_dir)} ({name} is not built)" for source in candidate_sources
            ]
            continue
        try:
            suite_names = list_suite_names(executable, working_directory, environment, deadline)
        except DeadlineReached:
            unsearched_sources.update(candidate_sources)
            unsearched += [
                f"{os.path.relpath(source, args.source_dir)} in {Path(executable).name}" for source in candidate_sources
            ]
            continue
        if suite_names is None:
            failed_sources.update(candidate_sources)
            continue
        for source in candidate_sources:
            if source.stem in suite_names and (executable, source.stem) not in suites:
                suites[(executable, source.stem)] = Suite(source.stem, executable, working_directory, environment, args)
                matched_sources.add(source)
    searched_sources = matched_sources | unsearched_sources | failed_sources
    unmatched_sources = [source for source in sources if source not in searched_sources]
    return list(suites.values()), unmatched_sources, unsearched, bool(failed_sources)


def parse_concurrency_levels(spec):
    levels = []
    for level_string in spec.split(","):
        level_string = level_string.strip()
        if not level_string:
            continue
        level = positive_int(level_string)
        if level not in levels:
            levels.append(level)
    if not levels:
        raise argparse.ArgumentTypeError("no concurrency levels specified")
    return levels


def positive_int(value):
    try:
        number = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError(f"invalid number: {value!r}") from None
    if number < 1:
        raise argparse.ArgumentTypeError(f"must be at least 1, not {number}")
    return number


def check_candidates(candidates, levels, deadline):
    reports = []
    skipped = []
    for index, candidate in enumerate(candidates):
        if deadline is not None and time.monotonic() >= deadline:
            skipped.extend(candidate.name for candidate in candidates[index:])
            break
        log(f"Checking {candidate.name} ({candidate.repeat}x each at -j{','.join(map(str, levels))})...")
        report = CandidateReport(name=candidate.name)
        saw_pass = False
        saw_fail = False
        ran_all_levels = False
        for requested_level in levels:
            level = requested_level
            if isinstance(candidate, Suite):
                level = candidate.level_that_fits_in_memory(requested_level)
            if level < requested_level:
                report.lowered = True
                if any(result.level == level for result in report.levels):
                    continue
            try:
                level_result = candidate.run(level, deadline)
            except (RuntimeError, OSError) as error:
                level_result = LevelResult(
                    level=level, repeat=candidate.repeat, runs=None, failures=0, error=str(error)
                )
            if level_result is None:
                break
            report.levels.append(level_result)
            if level_result.error:
                break
            saw_pass = saw_pass or (level_result.runs is not None and level_result.failures < level_result.runs)
            saw_fail = saw_fail or level_result.failures > 0
            if level_result.timed_out or (saw_pass and saw_fail):
                break
        else:
            ran_all_levels = True
        status = report.status()
        # Without failures, a candidate whose runs did not all finish has not been checked.
        cut_short = not ran_all_levels or any(
            result.runs is None or result.runs < result.repeat for result in report.levels
        )
        if not report.levels or (status == "reliable" and cut_short):
            skipped.append(candidate.name)
            continue
        reports.append(report)
        if status == "flaky":
            log(f"  FLAKY: {candidate.name} ({format_levels(report)})")
        elif status == "fail":
            log(f"  FAIL: {candidate.name}")
        elif status == "timeout":
            log(f"  TIMEOUT: {candidate.name}")
        elif status == "error":
            log(f"  ERROR: {candidate.name} ({format_levels(report)})")
    return reports, skipped


def format_levels(report):
    parts = []
    for result in report.levels:
        if result.error:
            parts.append(f"-j{result.level}: {result.error}")
            continue
        if result.runs is None:
            part = f"-j{result.level}: {result.failures} failed, number of runs unknown"
            if result.timed_out:
                part += ", timed out"
            parts.append(part)
            continue
        part = f"-j{result.level}: {result.failures}/{result.runs} failed"
        if result.timed_out:
            part += ", timed out"
        if result.runs < result.repeat:
            part += f", stopped after {result.runs} of {result.repeat} runs"
        parts.append(part)
    return "; ".join(parts)


def write_summary(reports, skipped, levels):
    flaky = [report for report in reports if report.status() == "flaky"]
    failing = [report for report in reports if report.status() == "fail"]
    timed_out = [report for report in reports if report.status() == "timeout"]
    errors = [report for report in reports if report.status() == "error"]

    lines = [
        f"Checked {len(reports)} candidate test(s) at parallelism levels {levels}: "
        f"{len(flaky)} flaky, {len(failing)} always failing, {len(timed_out)} timed out, {len(errors)} could not run.",
        "",
    ]

    if flaky:
        lines.append("Flaky tests")
        lines.append("")
        for report in flaky:
            lines.append(f"- {report.name} at {format_levels(report)}")
        lines.append("")

    if failing:
        lines.append("Tests that always fail")
        lines.append("")
        for report in failing:
            lines.append(f"- {report.name} at {format_levels(report)}")
        lines.append("")

    if timed_out:
        lines.append("Tests that timed out")
        lines.append("")
        for report in timed_out:
            lines.append(f"- {report.name} at {format_levels(report)}")
        lines.append("")

    if errors:
        lines.append("Tests that could not run")
        lines.append("")
        for report in errors:
            lines.append(f"- {report.name} at {format_levels(report)}")
        lines.append("")

    lowered = [report for report in reports if report.lowered]
    if lowered:
        lines.append("Run at lower levels, to fit in memory")
        lines.append("")
        for report in lowered:
            lines.append(f"- {report.name} at {format_levels(report)}")
        lines.append("")

    if skipped:
        lines.append("Not checked")
        lines.append("")
        for candidate in skipped:
            lines.append(f"- {candidate}")
        lines.append("")

    print("\n".join(lines))
    return flaky + failing + timed_out + errors


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--build-dir",
        required=True,
        type=Path,
        help="Build directory with the built test-web binary and the ctest tests of LibTest suites",
    )
    parser.add_argument(
        "--test-web-binary",
        type=Path,
        help="Path to the test-web binary (default: bin/test-web in the build directory)",
    )
    parser.add_argument("--base-ref", default="HEAD", help="Base revision to diff against (default: HEAD)")
    parser.add_argument(
        "--source-dir",
        type=Path,
        default=Path(os.environ.get("LADYBIRD_SOURCE_DIR", ".")),
        help="Repository root of the working tree (default: LADYBIRD_SOURCE_DIR or .)",
    )
    parser.add_argument(
        "--repeat", type=positive_int, default=100, help="Number of times to repeat each candidate (default: 100)"
    )
    parser.add_argument(
        "--suite-repeat",
        type=positive_int,
        default=20,
        help="Number of times to repeat each LibTest suite (default: 20)",
    )
    parser.add_argument(
        "--concurrency-levels",
        type=parse_concurrency_levels,
        default=f"1,{os.cpu_count() or 1}",
        help="Comma-separated --test-concurrency levels to run (default: 1,<nproc>)",
    )
    parser.add_argument(
        "--per-test-timeout",
        type=positive_int,
        default=30,
        help="Per-test timeout in seconds passed to test-web (default: 30)",
    )
    parser.add_argument(
        "--per-suite-timeout",
        type=positive_int,
        default=120,
        help="Timeout in seconds for one run of a LibTest suite (default: 120)",
    )
    parser.add_argument(
        "--deadline-seconds", type=int, default=0, help="Overall wall-clock budget in seconds (default: 0, no limit) "
    )
    parser.add_argument(
        "--python-executable", default="python3", help="Path to python3 for test-web (default: python3)"
    )
    parser.add_argument(
        "test_paths",
        nargs="*",
        metavar="TEST_PATH",
        help="Specific test files or directories, or C++ sources of LibTest suites, to check instead of discovering "
        "new and modified tests",
    )
    return parser.parse_args(argv)


def main(argv):
    args = parse_args(argv)
    install_signal_handlers()

    args.source_dir = args.source_dir.resolve()
    args.build_dir = args.build_dir.resolve()
    if args.test_web_binary is None:
        args.test_web_binary = args.build_dir / "bin" / ("test-web.exe" if os.name == "nt" else "test-web")
    args.test_web_binary = args.test_web_binary.resolve()
    levels = args.concurrency_levels
    deadline = None if args.deadline_seconds <= 0 else time.monotonic() + args.deadline_seconds

    changed_files = []
    if args.test_paths:
        web_paths = [path for path in args.test_paths if not is_suite_source(path)]
        suite_sources = [(args.source_dir / path).resolve() for path in args.test_paths if is_suite_source(path)]
        missing_sources = [source for source in suite_sources if not source.is_file()]
        for source in missing_sources:
            log(f"Error: no such C++ test source: {source}")
        if missing_sources:
            return 2
    else:
        changed_files = changed_test_files(args.source_dir, args.base_ref)
        web_paths = [path for path in changed_files if path.startswith(WEB_TEST_ROOT_RELATIVE.as_posix() + "/")]
        suite_sources = [(args.source_dir / path).resolve() for path in changed_files if is_suite_source(path)]
        suite_sources = [source for source in suite_sources if source.is_file()]

    with tempfile.TemporaryDirectory(prefix="flaky-tests-check-") as scratch:
        scratch_dir = Path(scratch).resolve()

        suites = []
        unsearched = []
        discovery_failed = False
        if suite_sources:
            log(f"Finding the LibTest suites of {len(suite_sources)} C++ test source(s) in {args.build_dir}...")
            suites, unmatched, unsearched, discovery_failed = find_suites(args, suite_sources, deadline)
            log(f"  {len(suites)} suite(s) found.")
            if args.test_paths and unmatched:
                for source in unmatched:
                    log(f"Error: no suite is named after {source}")
                return 2
            for source in unmatched:
                log(f"  No suite is named after {os.path.relpath(source, args.source_dir)}.")

        web_tests = []
        args.other_web_test_binaries = find_other_web_test_binaries(args, web_paths)
        missing_binaries = [
            binary for binary in (args.test_web_binary, *args.other_web_test_binaries) if not binary.exists()
        ]
        if web_paths and missing_binaries:
            for binary in missing_binaries:
                log(f"Error: {binary.stem} binary not found at {binary}")
            discovery_failed = True
        elif web_paths:
            try:
                if args.test_paths:
                    requested_tests = discover_requested_web_tests(args, web_paths, scratch_dir, deadline)
                    if requested_tests is None:
                        return 2
                    web_tests = requested_tests
                else:
                    web_tests = discover_changed_web_tests(args, changed_files, scratch_dir, deadline)
            except DeadlineReached:
                log("  Deadline reached while discovering web tests.")
                unsearched += web_paths
            except (RuntimeError, OSError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                log(f"Error: could not discover the web tests: {error}")
                discovery_failed = True

        candidates = [
            WebTest(name, args, scratch_dir / "results" / str(index)) for index, name in enumerate(web_tests)
        ] + suites
        if not candidates and not unsearched:
            if discovery_failed:
                return 2
            log("No new or modified tests: nothing to check.")
            return 0

        log(f"{len(candidates)} candidate test(s) to check at parallelism levels {levels}.")
        reports, skipped = check_candidates(candidates, levels, deadline)
        skipped += unsearched

    problems = write_summary(reports, skipped, levels)

    if skipped:
        log(f"Warning: {len(skipped)} candidate(s) were not checked.")
    if discovery_failed:
        log("Error: not all candidate tests could be discovered.")
        return 2
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
