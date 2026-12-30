#!/usr/bin/env python3
# Record the cargo invocations CMake describes, through recorder.rs, unless nothing they depend on changed since
# they were last recorded.
#   record.py <invocations dir> <records.jsonl> <build dir>
#
# Each file of the invocations dir describes one, a line each: the directory to run in, the file CMake expects it to
# make, then "env" and KEY=VALUE lines, then "depends" and the files its package's commands depend on, then "args" and
# cargo's command line.
import atexit
import collections
import concurrent.futures
import glob
import hashlib
import json
import os
import shutil
import subprocess
import sys
import threading

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from CargoReplay.units import required_arg  # noqa: E402
from CargoReplay.units import unit_key  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
RECORDER_SOURCE = os.path.join(HERE, "recorder.rs")


Invocation = collections.namedtuple("Invocation", "cwd env args output depends")

# What recording an invocation gave: the lane it ran in, its records, and the path rustc writes what it builds to.
Recording = collections.namedtuple("Recording", "lane records built")


class RecordingError(Exception):
    pass


def read_invocation(path):
    """The environment is what `cmake -E env` takes: KEY=VALUE, and --unset=KEY, which this gives as KEY: None."""
    lines = open(path).read().split("\n")
    env_at, depends_at, args_at = lines.index("env"), lines.index("depends"), lines.index("args")
    env = {}
    for line in lines[env_at + 1 : depends_at]:
        if line.startswith("--unset="):
            env[line.removeprefix("--unset=")] = None
        else:
            key, value = line.split("=", 1)
            env[key] = value
    return Invocation(
        cwd=lines[0],
        output=lines[1],
        env=env,
        depends=[d for d in lines[depends_at + 1 : args_at] if d],
        args=[a for a in lines[args_at + 1 :] if a],
    )


def test_binary_target(invocation):
    """The target a build of a test binary asks for, which test_rust_crate() names it after, or None."""
    if "/cargo/test-binaries/" not in invocation.output:
        return None
    args = invocation.args
    for flag in ("--test", "--example"):
        if flag in args:
            return args[args.index(flag) + 1].replace("-", "_")
    return required_arg(args, "--package").replace("-", "_")


def built_file(messages, manifest_path, output):
    """What rustc wrote of the file CMake expects as output, going by the messages of the cargo invocation."""
    artifacts = [json.loads(line) for line in messages.splitlines() if line.startswith("{")]
    # NB: What else an invocation builds of the package is for the target it asks for, so that one comes last. A library
    #     of another package can come after it, since a library compiles once the metadata of its dependencies is there.
    artifacts = [
        a
        for a in artifacts
        if a["reason"] == "compiler-artifact"
        and os.path.realpath(a["manifest_path"]) == os.path.realpath(manifest_path)
    ]
    for path in artifacts[-1]["filenames"] if artifacts else []:
        if os.path.isfile(path) and os.path.splitext(path)[1] == os.path.splitext(output)[1]:
            # The path is that of a copy where cargo made one. The stand-in holds the path rustc was to write.
            with open(path) as f:
                return f.read()
    raise RecordingError(f"error: cargo reported nothing it built for {output}")


def manifests(records_path):
    """The manifests of the packages in the workspace and the path dependencies, whose changes need re-recording."""
    found = set()
    for line in open(records_path):
        r = json.loads(line)
        manifest = r["env"].get("CARGO_MANIFEST_PATH")
        if manifest and os.sep + ".cargo" + os.sep not in manifest:
            found.add(manifest)
    return sorted(found)


def build_recorder(invocation, recorder):
    """Builds recorder.rs with the toolchain of the invocation, and returns whether that worked."""
    cwd, env, _, _ = invocation
    command = [env.get("CARGO_BUILD_RUSTC", "rustc"), "--edition=2024", "-Copt-level=1", "-Cstrip=symbols"]
    result = subprocess.run([*command, RECORDER_SOURCE, "-o", recorder], cwd=cwd, capture_output=True, text=True)
    if result.returncode != 0:
        sys.stderr.write(result.stderr)
        sys.stderr.write(f"error: building {RECORDER_SOURCE} failed\n")
    return result.returncode == 0


def read_log(path, root, build_dir):
    """The records recorder.rs wrote to the log at path, moved from the copy of the build directory at root."""
    # An invocation has no log if an earlier one already built all that it needs.
    if not os.path.exists(path):
        return
    with open(path, "rb") as f:
        fields = iter(os.fsdecode(f.read()).replace(root, build_dir).split("\0"))

    def take_list():
        return [next(fields) for _ in range(int(next(fields)))]

    for kind in fields:
        # What follows the last NUL.
        if not kind:
            return
        cwd = next(fields)
        if kind == "build-script":
            made = {"tag": next(fields)}
        else:
            made = {"outputs": dict(output.split("=", 1) for output in take_list())}
        argv = take_list()
        env = dict(variable.split("=", 1) for variable in take_list())
        unset = take_list()
        yield {"kind": kind, "cwd": cwd, **made, "argv": argv, "env": env, "unset": unset}


def record_all(invocations, shadow, recorder, base_env, build_dir):
    """The Recording of each invocation, or None if one failed."""
    # cargo locks the directory it builds into, so invocations only run at once in directories of their own. But each
    # directory costs building again what the invocations share, so there are only a few, the lanes, each of which runs
    # one invocation after another. More of them than this hardly makes recording faster.
    lane_count = min(8, os.cpu_count() or 1, len(invocations))
    # Each lane runs its invocations in order, so the first invocation that needs a unit always records it, whatever
    # lane it runs in. The records thus do not depend on which lane was free when.
    remaining = iter(range(len(invocations)))
    lock = threading.Lock()
    recordings = {}
    errors = {}

    def record_one(index, lane):
        cwd, env, args, expected_output = invocations[index]
        root = os.path.join(shadow, f"{lane:02}")
        log = os.path.join(shadow, f"{index:04}.log")
        args = list(args)
        target_dir = args.index("--target-dir") + 1
        args[target_dir] = os.path.join(root, os.path.relpath(args[target_dir], build_dir))
        manifest_path = os.path.join(cwd, required_arg(args, "--manifest-path"))
        os.makedirs(env.get("FFI_OUTPUT_DIR", cwd), exist_ok=True)
        run_env = {
            **{k: v for k, v in os.environ.items() if env.get(k, "") is not None},
            **{k: v for k, v in env.items() if v is not None},
            "CARGO_REPLAY_LOG": log,
            "CARGO_REPLAY_ROOT": root,
            "CARGO_REPLAY_BASE_ENV": os.path.abspath(base_env),
            "CARGO_INCREMENTAL": "0",
        }
        run_env["RUSTC_WRAPPER"] = recorder
        # Has cargo report what it builds, since where it puts that differs between its versions. Without the rendered
        # diagnostics, it would run rustc with other arguments than a build does.
        options = ["--message-format=json,json-diagnostic-rendered-ansi"]
        # The user's configuration can have cargo keep what rustc writes elsewhere, which other builds may share.
        options += ["--config", f"build.build-dir={json.dumps(args[target_dir], ensure_ascii=False)}"]
        at = args.index("rustc") + 1
        args[at:at] = options
        result = subprocess.run(args, cwd=cwd, env=run_env, capture_output=True, text=True)
        if result.returncode != 0:
            raise RecordingError(f"{result.stderr}error: recording `{' '.join(args)}` failed")
        built = built_file(result.stdout, manifest_path, expected_output)
        return Recording(lane, list(read_log(log, root, build_dir)), built.replace(root, build_dir))

    def run_lane(lane):
        while True:
            with lock:
                index = next(remaining, None) if not errors else None
            if index is None:
                return
            try:
                recordings[index] = record_one(index, lane)
            except RecordingError as error:
                errors[index] = error

    with concurrent.futures.ThreadPoolExecutor(max(lane_count, 1)) as executor:
        for lane in [executor.submit(run_lane, lane) for lane in range(lane_count)]:
            lane.result()
    for _, error in sorted(errors.items()):
        sys.stderr.write(f"{error}\n")
    return None if errors else [recordings[index] for index in range(len(invocations))]


def main():
    invocations_dir, records_path, build_dir = sys.argv[1:]
    build_dir = os.path.abspath(build_dir)
    files = sorted(glob.glob(os.path.join(invocations_dir, "*.txt")))
    invocations = [read_invocation(f)[:4] for f in files]  # cwd, env, args, output

    # The workspaces of the invocations, by where their Cargo.lock is, whose manifest holds the profiles.
    workspaces = set()
    for _, _, args, _ in invocations:
        root = os.path.dirname(os.path.normpath(required_arg(args, "--manifest-path")))
        while not os.path.exists(os.path.join(root, "Cargo.lock")) and os.path.dirname(root) != root:
            root = os.path.dirname(root)
        workspaces.add(root)
    workspace_manifests = sorted(os.path.join(root, "Cargo.toml") for root in workspaces)
    # And the configuration cargo reads, from where each invocation runs up and from its home, which can set profiles.
    cargo_home = os.environ.get("CARGO_HOME") or os.path.expanduser("~/.cargo")
    configuration = {os.path.join(cargo_home, name) for name in ("config.toml", "config")}
    for cwd, _, _, _ in invocations:
        directory = os.path.abspath(cwd)
        while True:
            configuration |= {os.path.join(directory, ".cargo", name) for name in ("config.toml", "config")}
            if os.path.dirname(directory) == directory:
                break
            directory = os.path.dirname(directory)
    workspace_manifests += sorted(path for path in configuration if os.path.exists(path))

    # What the records depend on: the invocations, the manifests and lock files, the toolchain, and this.
    def key_of(manifest_paths):
        key = hashlib.sha256()
        inputs = (
            files + glob.glob(os.path.join(HERE, "*.py")) + [RECORDER_SOURCE] + manifest_paths + workspace_manifests
        )
        # The build scripts cargo finds beside the manifests, which one that appears adds a unit of.
        inputs += [os.path.join(os.path.dirname(m), "build.rs") for m in manifest_paths]
        for root in workspaces:
            inputs += [os.path.join(root, "Cargo.lock"), os.path.join(root, "rust-toolchain.toml")]
        for path in sorted(set(p for p in inputs if p and os.path.exists(p))):
            key.update(path.encode() + b"\0" + open(path, "rb").read() + b"\0")
        # What in the environment cargo and rustup read, but what only changes how cargo prints or how what it built
        # runs, which shouldn't take recording again.
        ignored = ("CARGO_REPLAY_", "CARGO_TERM_", "RUST_BACKTRACE", "RUST_LIB_BACKTRACE", "RUST_LOG", "RUST_MIN_STACK")
        ignored += ("RUST_TEST_",)
        for k, v in sorted(os.environ.items()):
            if k.startswith(("CARGO", "RUST")) and not k.startswith(ignored):
                key.update(f"{k}={v}\0".encode())
        if invocations:
            cwd, env, _, _ = invocations[0]
            rustc = env.get("CARGO_BUILD_RUSTC", "rustc")
            key.update(subprocess.run([rustc, "-vV"], capture_output=True, cwd=cwd).stdout)
        return key.hexdigest()

    if all(os.path.exists(records_path + suffix) for suffix in ("", ".key", ".manifests")):
        recorded_manifests = [m for m in open(records_path + ".manifests").read().split("\n") if m]
        if open(records_path + ".key").read() == key_of(recorded_manifests):
            return 0

    # NB: Without the key, an interrupted recording is recorded again, and not taken for one that matched other inputs.
    if os.path.exists(records_path + ".key"):
        os.remove(records_path + ".key")

    # cargo builds into copies of the layout of the build directory, which the records are then moved from: when it runs
    # a unit again it removes what the unit made, which must not be what the build made.
    shadow = os.path.join(os.path.dirname(os.path.abspath(records_path)), "shadow")
    if os.path.exists(shadow):
        shutil.rmtree(shadow)
    os.makedirs(shadow)
    recorder = os.path.join(shadow, "recorder")
    if invocations and not build_recorder(invocations[0], recorder):
        return 1
    # The environment configuring has, which the recorder records what the invocations change of. It may hold secrets,
    # so it is the user's alone to read, and is gone once recorded.
    base_env = records_path + ".env"
    with open(os.open(base_env, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "wb") as f:
        f.write(b"".join(k + b"=" + v + b"\0" for k, v in os.environb.items()))
    atexit.register(os.remove, base_env)

    recordings = record_all(invocations, shadow, recorder, base_env, build_dir)
    if recordings is None:
        return 1

    # Where CMake looks for what the invocations build, by the path rustc writes it to.
    uplifts = collections.defaultdict(list)
    for invocation, recording in zip(invocations, recordings):
        uplifts[recording.built].append(invocation[3])

    new_records = records_path + ".new"
    first_records = {}
    with open(new_records, "w") as f:
        for index, recording in enumerate(recordings):
            for r in recording.records:
                # An invocation builds again what an earlier one of another lane built. What cargo builds twice in the
                # same lane is left for generate.py to report, as is what two lanes build differently.
                first_lane, first = first_records.setdefault(unit_key(r), (recording.lane, r))
                if first_lane != recording.lane and first["argv"] == r["argv"]:
                    continue
                r["invocation"] = index
                if r["kind"] == "rustc":
                    written = r["outputs"].values()
                    r["uplifts"] = [[path, uplifted] for path in written for uplifted in uplifts.get(path, ())]
                f.write(json.dumps(r) + "\n")
    os.replace(new_records, records_path)
    # A failed recording leaves it, to look at what cargo did.
    shutil.rmtree(shadow)
    new_manifests = sorted(set(manifests(records_path)) | set(workspace_manifests))
    with open(records_path + ".manifests", "w") as f:
        f.write("\n".join(new_manifests))
    with open(records_path + ".key", "w") as f:
        f.write(key_of(new_manifests))
    return 0


if __name__ == "__main__":
    sys.exit(main())
