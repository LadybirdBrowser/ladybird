#!/usr/bin/env python3
# Turn the records record.py made into CMake custom commands that build the same as cargo would, without cargo.
#   generate.py <records.jsonl> <invocations dir> <out.cmake> <scripts dir> <driver> [--file-variable name]...
#               [--rustc-wrapper program]
#
# The outputs of the commands of each package are in ${CARGO_REPLAY_OUTPUTS_<package>}, the packages in
# ${CARGO_REPLAY_PACKAGE_NAMES}. The commands of the package an invocation builds depend on the files the invocation
# names, and a build script run depends on the file that each variable --file-variable names holds in its environment,
# since it reads that file. The driver runs rustc through the --rustc-wrapper program, as cargo runs it through
# RUSTC_WRAPPER, which recording takes the place of; see the driver's rustc_wrapper().
import argparse
import hashlib
import json
import os
import shlex
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from CargoReplay import subst  # noqa: E402
from CargoReplay.record import read_invocation  # noqa: E402
from CargoReplay.record import test_binary_target  # noqa: E402
from CargoReplay.units import arg  # noqa: E402
from CargoReplay.units import codegen_option  # noqa: E402
from CargoReplay.units import crate_types  # noqa: E402
from CargoReplay.units import externs  # noqa: E402
from CargoReplay.units import outputs  # noqa: E402
from CargoReplay.units import required_arg  # noqa: E402

LINKED = ("staticlib", "bin", "proc-macro", "cdylib", "dylib")


def stamp_of(out_dir):
    # Beside cargo's own copy of the build script's output, which recording overwrites with stand-ins.
    return os.path.join(os.path.dirname(out_dir), "output.replay")


def write_if_changed(path, content):
    if not os.path.exists(path) or open(path).read() != content:
        with open(path, "w") as f:
            f.write(content)


def cmake_quote(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("$", "\\$").replace(";", "\\;") + '"'


def dependency_quote(s):
    # A generator expression, such as the file of a library the tests link, which CMake knows only when it generates.
    return f'"{s}"' if s.startswith("$<") else cmake_quote(s)


def name_of(path):
    # What is named for what it makes is the same from one recording to the next, unlike the order cargo ran things in,
    # so that a command that doesn't change isn't run again.
    return hashlib.sha256(path.encode()).hexdigest()[:16]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("records")
    parser.add_argument("invocations")
    parser.add_argument("out")
    parser.add_argument("scripts")
    parser.add_argument("driver")
    parser.add_argument("--file-variable", action="append", default=[])
    parser.add_argument("--rustc-wrapper", default="")
    options = parser.parse_args()

    invocations = [
        read_invocation(os.path.join(options.invocations, f))
        for f in sorted(os.listdir(options.invocations))
        if f.endswith(".txt")
    ]
    # What a build of a test binary depends on is for the test binary alone, unlike what a library's does.
    package_depends = {}
    test_depends = {}
    for index, invocation in enumerate(invocations):
        if test_binary_target(invocation) is not None:
            test_depends[index] = invocation.depends
        else:
            package_depends.setdefault(arg(invocation.args, "--package"), []).extend(invocation.depends)

    units = []
    seen = {}
    for line in open(options.records):
        r = json.loads(line)
        args = r["argv"][1:]
        key = (
            r["env"]["OUT_DIR"]
            if r["kind"] == "build-script"
            else (arg(args, "--out-dir"), arg(args, "--crate-name"), codegen_option(args, "extra-filename"))
        )
        # cargo doesn't run a unit again once an earlier invocation built it.
        if key in seen:
            if {**seen[key], "invocation": None} != {**r, "invocation": None}:
                sys.exit(f"error: cargo invocations disagree about {key}")
            continue
        seen[key] = r
        units.append(r)

    stamps = {r["tag"]: stamp_of(r["env"]["OUT_DIR"]) for r in units if r["kind"] == "build-script"}

    # What a lib provides to whatever names it in --extern: (its rlib, its metadata, what it was compiled against).
    # Linking takes the rlibs, compiling the metadata.
    libs = {}
    for r in units:
        if r["kind"] != "rustc":
            continue
        args = r["argv"][1:]
        outs = outputs(args)
        # A proc macro is in it too, since rustc loads one that a dependency re-exports.
        rlib = outs.get("link:lib") or outs.get("link:rlib") or outs.get("link:proc-macro")
        if rlib:
            entry = (rlib, outs.get("metadata", rlib), externs(args))
            libs[rlib] = entry
            if "metadata" in outs:
                libs[outs["metadata"]] = entry

    def under(names, seen_names, which):
        """The rlib (which=0) or metadata (which=1) of each lib below names."""
        for n in names:
            if n in libs and n not in seen_names:
                seen_names.add(n)
                yield libs[n][which]
                yield from under(libs[n][2], seen_names, which)

    commands = []  # (record, argv, outputs, inputs, depfile, comment, dependencies)
    for r in units:
        package = r["env"].get("CARGO_PKG_NAME", "")
        tags = sorted(subst.tags_in(r["argv"], r["env"]))
        if r["kind"] == "build-script":
            stamp = stamp_of(r["env"]["OUT_DIR"])
            ins = [r["argv"][0]] + [stamps[t] for t in tags] + package_depends.get(package, [])
            ins += [r["env"][v] for v in options.file_variable if r["env"].get(v)]
            # NB: A build script that a build of a test binary runs, and nothing else, is one of what only tests build,
            #     such as for the test-support of a crate, which looks for the libraries the tests link.
            if r["invocation"] in test_depends:
                ins += test_depends[r["invocation"]]
            comment = f"Running build script of {package}"
            commands.append((r, r["argv"], [stamp], ins, stamp + ".d", comment, []))
            continue
        argv = r["argv"]
        args = argv[1:]
        crate = arg(args, "--crate-name")
        outs = outputs(args)
        ins = externs(args) + [stamps[t] for t in tags] + package_depends.get(package, [])
        if "OUT_DIR" in r["env"] and crate != "build_script_build":
            # What the package's build script generates, which the crate includes.
            ins.append(stamp_of(r["env"]["OUT_DIR"]))
        linking = any(t in LINKED for t in crate_types(args)) or "--test" in args
        if linking and r["invocation"] in test_depends:
            ins += test_depends[r["invocation"]]
        if linking:
            # Linking takes the rlibs of everything below, not just the metadata the compile needs.
            ins += sorted(p for p in set(under(externs(args), set(), 0)) if not p.endswith((".so", ".dylib")))
        # What rustc reads of the dependencies, for a distributor that sends the job elsewhere: their metadata, and
        # that of what they depend on, which rustc finds in the dependency directory.
        dependencies = sorted(set(externs(args)) | set(under(externs(args), set(), 0 if linking else 1)))
        built = [p for k, p in outs.items() if k != "dep-info"]
        commands.append((r, argv, built, ins, outs.get("dep-info"), f"Compiling {package or crate}", dependencies))
        for built_path, uplifted in r["uplifts"]:
            # NB: Linked, as cargo does, which also leaves one that cargo linked before alone.
            commands.append((r, ["ln", "-f", built_path, uplifted], [uplifted], [built_path], None, None, []))

    os.makedirs(options.scripts, exist_ok=True)
    scripts = set()
    produced = set()
    packages = set()
    cmake = []
    for r, argv, outs, ins, depfile, comment, dependencies in commands:
        env = r["env"]
        if "panic-abort-tests" in argv or "-Zpanic-abort-tests" in argv:
            # The one rustc of a test build that takes an unstable flag; see Meta/Generators/rustc-for-tests.sh.
            env = {**env, "RUSTC_BOOTSTRAP": "1"}
        run_in_env = "env " + " ".join(
            [f"-u {shlex.quote(k)}" for k in r["unset"]] + [shlex.quote(f"{k}={v}") for k, v in env.items()]
        )
        tags = [f"{t}={stamps[t]}" for t in sorted(subst.tags_in(r["argv"], r["env"]))]
        lines = ["set -e", f"cd {shlex.quote(r['cwd'])}"]
        if comment is None:
            lines.append(shlex.join(argv))
            if "OUT_DIR" in env:
                # Which build script's output the library was built with, for sync_rust_ffi_header.cmake.
                note = outs[0] + ".out-dir"
                lines.append(f"printf %s {shlex.quote(env['OUT_DIR'])} > {shlex.quote(note)}")
                outs = outs + [note]
        elif r["kind"] == "build-script":
            lines.append(f"mkdir -p {shlex.quote(env['OUT_DIR'])}")
            run = [options.driver, "build-script", outs[0]] + tags + ["--"] + argv
            lines.append(f"{run_in_env} {shlex.join(run)}")
        else:
            listed = "".join(d + "\n" for d in dependencies)
            dependencies_file = os.path.join(options.scripts, name_of(listed) + ".deps")
            write_if_changed(dependencies_file, listed)
            scripts.add(os.path.basename(dependencies_file))
            target_directory = required_arg(invocations[r["invocation"]].args, "--target-dir")
            run = [options.driver, "rustc", depfile or "", dependencies_file, target_directory] + tags + ["--"] + argv
            lines.append(f"{run_in_env} {shlex.join(run)}")
            if arg(argv[1:], "--crate-name") == "build_script_build":
                # cargo runs the build script through a hardlink without the hash.
                link = os.path.join(os.path.dirname(outs[0]), "build-script-build")
                lines.append(shlex.join(["ln", "-f", outs[0], link]))
                outs = outs + [link]
        # What the driver runs runs again when the driver changes, which can write what it writes differently.
        if comment is not None:
            ins = ins + [options.driver]
        # Commands can hold newlines, which ninja can't, so each lives in a script of its own, named for what it holds:
        # a configure that stops before the graph is written again leaves the scripts of the old one as they were.
        content = "\n".join(lines) + "\n"
        script = os.path.join(options.scripts, name_of(content) + ".sh")
        scripts.add(os.path.basename(script))
        write_if_changed(script, content)
        produced.update(outs)
        package = r["env"].get("CARGO_PKG_NAME", "")
        cmake.append(
            "add_custom_command(\n"
            f"    OUTPUT {' '.join(map(cmake_quote, outs))}\n"
            f"    COMMAND /bin/sh {cmake_quote(script)}\n"
            f"    DEPENDS {' '.join(map(dependency_quote, sorted(set(ins))))}\n"
            + (f"    DEPFILE {cmake_quote(depfile)}\n" if depfile else "")
            + (f"    COMMENT {cmake_quote(comment)}\n" if comment else "")
            + "    VERBATIM\n)\n"
            + f"list(APPEND CARGO_REPLAY_OUTPUTS_{package} {' '.join(map(cmake_quote, outs))})\n"
        )
        packages.add(package)

    for invocation in invocations:
        if invocation.output and invocation.output not in produced:
            sys.exit(f"error: nothing in the recording makes {invocation.output}")

    with open(options.out + ".tmp", "w") as f:
        f.write(f"set(CARGO_REPLAY_PACKAGE_NAMES {' '.join(sorted(packages))})\n\n")
        f.write("\n".join(cmake))
    os.replace(options.out + ".tmp", options.out)
    # NB: Beside the driver, rather than in the commands, which a change of the wrapper alone would run again: cargo
    #     doesn't build again for one either.
    write_if_changed(os.path.join(os.path.dirname(options.driver), "rustc-wrapper"), options.rustc_wrapper)

    # Only once the new graph is written, which the old scripts are no longer of.
    for f in os.listdir(options.scripts):
        if f not in scripts:
            os.remove(os.path.join(options.scripts, f))
    return 0


if __name__ == "__main__":
    sys.exit(main())
