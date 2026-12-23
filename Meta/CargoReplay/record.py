#!/usr/bin/env python3
# Record the cargo invocations CMake describes, through recorder.py, unless nothing they depend on changed since
# they were last recorded.
#   record.py <invocations dir> <records.jsonl> <build dir>
#
# Each file of the invocations dir describes one, a line each: the directory to run in, the file CMake expects it to
# make, then "env" and KEY=VALUE lines, then "depends" and the files its package's commands depend on, then "args" and
# cargo's command line.
import atexit
import collections
import glob
import hashlib
import json
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from CargoReplay.subst import tag  # noqa: E402
from CargoReplay.units import arg  # noqa: E402
from CargoReplay.units import codegen_option  # noqa: E402
from CargoReplay.units import outputs  # noqa: E402
from CargoReplay.units import required_arg  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))


Invocation = collections.namedtuple("Invocation", "cwd env args output depends")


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


def copy_test_binaries(log, invocations):
    """Has each build of a test binary copy what it builds to where CMake runs it from, as cargo's uplifts are."""
    records = [json.loads(line) for line in open(log)]
    for index, invocation in enumerate(invocations):
        target = test_binary_target(invocation)
        if target is None:
            continue
        built = [
            r
            for r in records
            if r["invocation"] == index and r["kind"] == "rustc" and arg(r["argv"][1:], "--crate-name") == target
        ]
        if not built:
            sys.exit(f"error: recording {invocation.output} recorded no build of {target}")
        unit = built[-1]
        unit_outputs = outputs(unit["argv"][1:])
        binary = unit_outputs.get("link:test") or unit_outputs.get("link:bin")
        unit["uplifts"].append([binary, invocation.output])
    with open(log, "w") as f:
        f.writelines(json.dumps(r) + "\n" for r in records)


def same_content(a, b):
    with open(a, "rb") as f, open(b, "rb") as g:
        return f.read() == g.read()


def manifests(records_path):
    """The manifests of the packages in the workspace and the path dependencies, whose changes need re-recording."""
    found = set()
    for line in open(records_path):
        r = json.loads(line)
        manifest = r["env"].get("CARGO_MANIFEST_PATH")
        if manifest and os.sep + ".cargo" + os.sep not in manifest:
            found.add(manifest)
    return sorted(found)


def main():
    invocations_dir, records_path, build_dir = sys.argv[1:]
    build_dir = os.path.abspath(build_dir)
    files = sorted(glob.glob(os.path.join(invocations_dir, "*.txt")))
    invocations = [read_invocation(f)[:3] for f in files]  # cwd, env, args

    # The workspaces of the invocations, by where their Cargo.lock is, whose manifest holds the profiles.
    workspaces = set()
    for _, _, args in invocations:
        root = os.path.dirname(os.path.normpath(required_arg(args, "--manifest-path")))
        while not os.path.exists(os.path.join(root, "Cargo.lock")) and os.path.dirname(root) != root:
            root = os.path.dirname(root)
        workspaces.add(root)
    workspace_manifests = sorted(os.path.join(root, "Cargo.toml") for root in workspaces)
    # And the configuration cargo reads, from where each invocation runs up and from its home, which can set profiles.
    cargo_home = os.environ.get("CARGO_HOME") or os.path.expanduser("~/.cargo")
    configuration = {os.path.join(cargo_home, name) for name in ("config.toml", "config")}
    for cwd, _, _ in invocations:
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
        inputs = files + glob.glob(os.path.join(HERE, "*.py")) + manifest_paths + workspace_manifests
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
            cwd, env, _ = invocations[0]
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

    # cargo builds into a copy of the layout of the build directory, which the records are then moved from: when it
    # runs a unit again it removes what the unit made, which mustn't be what the build made.
    shadow = os.path.join(os.path.dirname(os.path.abspath(records_path)), "shadow")
    if os.path.exists(shadow):
        shutil.rmtree(shadow)
    log = records_path + ".new"
    if os.path.exists(log):
        os.remove(log)
    # The environment configuring has, which the recorder records what the invocations change of. It may hold secrets,
    # so it is the user's alone to read, and is gone once recorded.
    base_env = records_path + ".env"
    with open(os.open(base_env, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
        json.dump(dict(os.environ), f)
    atexit.register(os.remove, base_env)
    # The records each invocation made, by where they start in the log.
    starts = []
    for cwd, env, args in invocations:
        starts.append(sum(1 for _ in open(log)) if os.path.exists(log) else 0)
        args = list(args)
        target_dir = args.index("--target-dir") + 1
        args[target_dir] = os.path.join(shadow, os.path.relpath(args[target_dir], build_dir))
        os.makedirs(env.get("FFI_OUTPUT_DIR", cwd), exist_ok=True)
        run_env = {
            **{k: v for k, v in os.environ.items() if env.get(k, "") is not None},
            **{k: v for k, v in env.items() if v is not None},
            "CARGO_REPLAY_LOG": log,
            "CARGO_REPLAY_ROOT": shadow,
            "CARGO_REPLAY_BASE_ENV": base_env,
            "CARGO_INCREMENTAL": "0",
        }
        run_env["RUSTC_WRAPPER"] = os.path.join(HERE, "recorder.py")
        result = subprocess.run(args, cwd=cwd, env=run_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if result.returncode != 0:
            sys.stderr.write(result.stdout)
            sys.stderr.write(f"error: recording `{' '.join(args)}` failed\n")
            return 1

    def moved(value):
        if isinstance(value, str):
            return value.replace(shadow, build_dir)
        if isinstance(value, list):
            return [moved(v) for v in value]
        if isinstance(value, dict):
            return {moved(k): moved(v) for k, v in value.items()}
        return value

    with open(log + ".moved", "w") as f:
        for index, line in enumerate(open(log)):
            r = json.loads(line)
            r["invocation"] = max(i for i, start in enumerate(starts) if start <= index)
            if r["kind"] == "build-script":
                r["tag"] = tag(r["env"]["OUT_DIR"], shadow)
            else:
                # cargo hardlinks or, where it can't, copies the artifacts of the package it was asked for out of
                # deps/, without the hash, which is where CMake looks for them.
                args = r["argv"][1:]
                extra = codegen_option(args, "extra-filename") or ""
                r["uplifts"] = []
                for kind, path in outputs(args).items():
                    if kind not in ("link:staticlib", "link:bin", "link:lib", "link:rlib"):
                        continue
                    if arg(args, "--crate-name") == "build_script_build":
                        continue
                    if kind == "link:bin":
                        name = r["env"]["CARGO_BIN_NAME"]
                    else:
                        name = os.path.basename(path).replace(extra, "")
                    uplifted = os.path.join(os.path.dirname(os.path.dirname(path)), name)
                    if os.path.exists(uplifted) and (os.path.samefile(uplifted, path) or same_content(uplifted, path)):
                        r["uplifts"].append([path, uplifted])
            f.write(json.dumps(moved(r)) + "\n")
    os.replace(log + ".moved", log)
    copy_test_binaries(log, [read_invocation(f) for f in files])

    os.replace(log, records_path)
    new_manifests = sorted(set(manifests(records_path)) | set(workspace_manifests))
    with open(records_path + ".manifests", "w") as f:
        f.write("\n".join(new_manifests))
    with open(records_path + ".key", "w") as f:
        f.write(key_of(new_manifests))
    return 0


if __name__ == "__main__":
    sys.exit(main())
