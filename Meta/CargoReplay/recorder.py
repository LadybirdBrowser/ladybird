#!/usr/bin/env python3
# A RUSTC_WRAPPER that records the units cargo builds instead of building them: argv, directory and what cargo and
# its caller set in the environment, beyond $CARGO_REPLAY_BASE_ENV, of each rustc, as JSON lines in $CARGO_REPLAY_LOG.
# Empty files stand in for what rustc would write; cargo builds into a copy of the build directory's layout at
# $CARGO_REPLAY_ROOT, so that it doesn't disturb what the build made.
#
# Build scripts aren't run through the wrapper, so the binary of each is a stand-in too, which records how cargo runs
# it and prints stand-ins for its output (see subst.py).
import fcntl
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from CargoReplay.subst import stand_ins  # noqa: E402
from CargoReplay.subst import tag  # noqa: E402
from CargoReplay.units import arg  # noqa: E402
from CargoReplay.units import outputs  # noqa: E402

# Jobserver descriptors only mean something to the process cargo spawned, the recording's own variables to the
# recording, and the shell's idea of the working directory to nothing: the driver runs a command where it was
# recorded.
# The python3 of Xcode, which may run this, adds to the MANPATH of the terminal, which no command reads.
VOLATILE_ENV = (
    "CARGO_MAKEFLAGS",
    "MAKEFLAGS",
    "MFLAGS",
    "PWD",
    "OLDPWD",
    "MANPATH",
    "CARGO_REPLAY_LOG",
    "CARGO_REPLAY_ROOT",
    "CARGO_REPLAY_BASE_ENV",
    "RUSTC_WRAPPER",
)


def record(kind, argv):
    # Only what CMake and cargo set; the rest the build inherits, as it does building with cargo.
    with open(os.environ["CARGO_REPLAY_BASE_ENV"]) as f:
        base = json.load(f)
    env = {k: v for k, v in os.environ.items() if k not in VOLATILE_ENV and base.get(k) != v}
    unset = sorted(k for k in base if k not in os.environ and k not in VOLATILE_ENV)
    line = json.dumps({"kind": kind, "argv": argv, "env": env, "unset": unset, "cwd": os.getcwd()}) + "\n"
    with open(os.environ["CARGO_REPLAY_LOG"], "a") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.write(line)


BUILD_SCRIPT = """#!{python} -I
import sys
sys.path.insert(0, {package_root!r})
from CargoReplay.recorder import build_script_main
build_script_main()
"""


def build_script_main():
    record("build-script", sys.argv)
    sys.stdout.write(stand_ins(tag(os.environ["OUT_DIR"], os.environ["CARGO_REPLAY_ROOT"])))


def fake(args):
    outs = outputs(args)
    for kind, path in outs.items():
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            if kind == "link:bin" and arg(args, "--crate-name") == "build_script_build":
                package_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
                f.write(BUILD_SCRIPT.format(python=sys.executable, package_root=package_root))
            elif kind == "dep-info":
                # cargo reads this for its own bookkeeping.
                f.write(" ".join(p for k, p in outs.items() if k != "dep-info") + ":\n")
            else:
                # Which tells a copy cargo makes of it from one of another output (see record.py).
                f.write(path)
        if kind in ("link:bin", "link:test"):
            os.chmod(path, 0o755)
    if "artifacts" in (arg(args, "--json") or ""):
        for kind, path in outs.items():
            emit = "link" if kind.startswith("link") else kind
            sys.stderr.write(json.dumps({"$message_type": "artifact", "artifact": path, "emit": emit}) + "\n")


def main():
    rustc, args = sys.argv[1], sys.argv[2:]
    if arg(args, "--crate-name") is None or any(a.startswith("--print") for a in args):
        # cargo's probes of the compiler.
        os.execv(rustc, [rustc] + args)
    fake(args)
    record("rustc", [rustc] + args)


if __name__ == "__main__":
    main()
