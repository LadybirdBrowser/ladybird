#!/usr/bin/env python3

# Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
# Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
# Copyright (c) 2025, Nicolas Danelon <nicolasdanelon@gmail.com>
# Copyright (c) 2026, Ali Mohammad Pur <ali@ladybird.org>
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import os
import re
import shutil
import sys

from pathlib import Path
from typing import Optional

sys.path.append(str(Path(__file__).resolve().parent))

from Utils.build_vcpkg import build_vcpkg
from Utils.find_compiler import pick_host_compiler
from Utils.host_platform import HostArchitecture
from Utils.host_platform import HostSystem
from Utils.host_platform import Platform
from Utils.utils import run_command
from Utils.vcpkg_deps import build_dependencies

LADYBIRD_SOURCE_DIR = Path(__file__).resolve().parent.parent


def main():
    platform = Platform()
    (default_cc, default_cxx) = platform.default_compiler()

    parser = argparse.ArgumentParser(description="Ladybird")
    subparsers = parser.add_subparsers(dest="command")

    preset_parser = argparse.ArgumentParser(add_help=False)
    preset_parser.add_argument(
        "--preset",
        required=False,
        default=os.environ.get("BUILD_PRESET", "Release"),
    )

    compiler_parser = argparse.ArgumentParser(add_help=False)
    compiler_parser.add_argument("--cc", required=False, default=default_cc)
    compiler_parser.add_argument("--cxx", required=False, default=default_cxx)
    compiler_parser.add_argument("--jobs", "-j", required=False)
    compiler_parser.add_argument(
        "--rust",
        required=False,
        choices=("cargo", "cargo-replay"),
        help="How to build the Rust crates: with cargo, or from a recording of cargo's builds in the one build graph "
        "(LADYBIRD_CARGO_REPLAY), the default except on Windows. Without it, a build directory keeps what it was "
        "configured with.",
    )

    target_parser = argparse.ArgumentParser(add_help=False)
    target_parser.add_argument("target", nargs=argparse.OPTIONAL)

    build_parser = subparsers.add_parser(
        "build", help="Compiles the target binaries", parents=[preset_parser, compiler_parser, target_parser]
    )
    build_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the build system"
    )

    test_parser = subparsers.add_parser(
        "test", help="Runs the unit tests on the build host", parents=[preset_parser, compiler_parser]
    )
    test_parser.add_argument(
        "pattern", nargs=argparse.OPTIONAL, help="Limits the tests that are run to those that match the regex pattern"
    )

    run_parser = subparsers.add_parser(
        "run", help="Runs the application on the build host", parents=[preset_parser, compiler_parser, target_parser]
    )
    run_parser.add_argument(
        "--no-build", action="store_true", help="Run an existing binary without configuring or building"
    )
    run_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the application"
    )

    debug_parser = subparsers.add_parser(
        "debug",
        help="Launches the application on the build host in a gdb or lldb session",
        parents=[preset_parser, compiler_parser, target_parser],
    )
    debug_parser.add_argument("--debugger", required=False, default=platform.default_debugger())
    debug_parser.add_argument(
        "-cmd", action="append", required=False, default=[], help="Additional commands passed through to the debugger"
    )
    debug_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the build system"
    )

    profile_parser = subparsers.add_parser(
        "profile",
        help="Launches the application under callgrind for performance profiling",
        parents=[preset_parser, compiler_parser, target_parser],
    )
    profile_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the application"
    )

    install_parser = subparsers.add_parser(
        "install", help="Installs the target binary", parents=[preset_parser, compiler_parser, target_parser]
    )

    install_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the build system"
    )

    vcpkg_parser = subparsers.add_parser(
        "vcpkg", help="Ensure that dependencies are available", parents=[preset_parser]
    )
    vcpkg_parser.add_argument("--jobs", "-j", required=False)

    deps_parser = subparsers.add_parser(
        "deps", help="Builds the third-party dependencies", parents=[preset_parser, compiler_parser]
    )
    deps_parser.add_argument("--fetch", action="store_true", help="Only download dependency sources")
    deps_parser.add_argument(
        "--rebuild", action="store_true", help="Rebuild all dependencies through the graph, ignoring prior state"
    )

    subparsers.add_parser("clean", help="Cleans the build environment", parents=[preset_parser])

    rebuild_parser = subparsers.add_parser(
        "rebuild",
        help="Cleans the build environment and compiles the target binaries",
        parents=[preset_parser, compiler_parser, target_parser],
    )
    rebuild_parser.add_argument(
        "args", nargs=argparse.REMAINDER, help="Additional arguments passed through to the build system"
    )

    addr2line_parser = subparsers.add_parser(
        "addr2line",
        help="Resolves the addresses in the target binary to a file:line",
        parents=[preset_parser, compiler_parser, target_parser],
    )
    addr2line_parser.add_argument("--program", required=False, default=platform.default_symbolizer())
    addr2line_parser.add_argument("addresses", nargs=argparse.REMAINDER)

    args = parser.parse_args()

    if not args.command:
        parser.print_help()
        sys.exit(1)

    # FIXME: The devcontainer installation script (.devcontainer/features/vcpkg-cache/install.sh) currently runs as the
    #        root user. We should set up the vcpkg cache as a non-root user.
    if args.command == "vcpkg":
        _, vcpkg_preset_dir = configure_build_env(platform, args.preset, args.jobs)
        build_vcpkg(vcpkg_preset_dir)
        return

    if platform.host_system != HostSystem.Windows and os.geteuid() == 0:
        print("Do not run ladybird.py as root, your Build directory will become root-owned", file=sys.stderr)
        sys.exit(1)
    elif (
        platform.host_system == HostSystem.Windows
        and "VCINSTALLDIR" not in os.environ
        and not (args.command == "run" and args.no_build)
    ):
        print("ladybird.py must be run from a Visual Studio enabled environment", file=sys.stderr)
        sys.exit(1)

    if "target" in args:
        if args.target == "Ladybird":
            args.target = "ladybird"
        # Accept a helper's executable name in place of its target name.
        targets_by_executable_name = {name: target for target, name in HELPER_EXECUTABLE_NAMES.items()}
        args.target = targets_by_executable_name.get(args.target, args.target)
        if not args.target and args.command not in ("build", "rebuild"):
            args.target = "ladybird"

    if args.command == "build":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target, args.args)
    elif args.command == "test":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs)
        test_main(build_dir, args.preset, args.jobs, args.pattern)
    elif args.command == "run":
        if args.preset == "Sanitizer":
            # FIXME: Find some way to centralize these b/w CMakePresets.json, CI files, Documentation and here.
            os.environ["ASAN_OPTIONS"] = os.environ.get(
                "ASAN_OPTIONS",
                "strict_string_checks=1:check_initialization_order=1:strict_init_order=1:"
                "detect_stack_use_after_return=1:allocator_may_return_null=1",
            )
            os.environ["UBSAN_OPTIONS"] = os.environ.get(
                "UBSAN_OPTIONS", "print_stacktrace=1:print_summary=1:halt_on_error=1"
            )
        if args.no_build:
            build_dir, _ = configure_build_env(platform, args.preset, args.jobs)
        else:
            build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
            build_main(build_dir, args.jobs, args.target)
        run_main(platform.host_system, build_dir, args.target, args.args)
    elif args.command == "debug":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target, args.args)
        debug_main(platform.host_system, build_dir, args.target, args.debugger, args.cmd)
    elif args.command == "profile":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target)
        profile_main(platform.host_system, build_dir, args.target, args.args)
    elif args.command == "install":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target, args.args)
        build_main(build_dir, args.jobs, "install", args.args)
    elif args.command == "deps":
        if platform.host_system == HostSystem.Windows:
            parser.error(
                "The deps command is not supported on Windows; dependencies are built during CMake configuration"
            )
        build_preset_dir, vcpkg_preset_dir = configure_build_env(platform, args.preset, args.jobs)
        build_vcpkg(vcpkg_preset_dir)
        (cc, cxx) = pick_host_compiler(platform, args.cc, args.cxx)
        build_dependencies(
            platform, args.preset, build_preset_dir, cc, cxx, args.jobs, fetch_only=args.fetch, rebuild=args.rebuild
        )
    elif args.command == "clean":
        clean_main(platform, args.preset)
    elif args.command == "rebuild":
        clean_main(platform, args.preset)
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target, args.args)
    elif args.command == "addr2line":
        build_dir = configure_main(platform, args.preset, args.cc, args.cxx, args.jobs, args.rust)
        build_main(build_dir, args.jobs, args.target)
        addr2line_main(build_dir, args.target, args.program, args.addresses)


def configure_main(
    platform: Platform, preset: str, cc: str, cxx: str, jobs: Optional[str], rust: Optional[str] = None
) -> Path:
    build_preset_dir, vcpkg_preset_dir = configure_build_env(platform, preset, jobs)
    build_vcpkg(vcpkg_preset_dir)

    # On Windows the dependencies are still built by vcpkg's toolchain file at configure time.
    staged_deps = platform.host_system != HostSystem.Windows
    vcpkg_triplet = None

    if staged_deps:
        (cc, cxx) = pick_host_compiler(platform, cc, cxx)
        vcpkg_triplet = build_dependencies(platform, preset, build_preset_dir, cc, cxx, jobs)

    cargo_replay_args = []
    if rust is not None:
        cargo_replay_args.append(f"-DLADYBIRD_CARGO_REPLAY={'ON' if rust == 'cargo-replay' else 'OFF'}")

    if build_preset_dir.joinpath("build.ninja").exists() or build_preset_dir.joinpath("ladybird.sln").exists():
        # A configured build directory is left as it is, but for how to build Rust when that was asked for and it
        # differs from what the directory was configured with, or the directory doesn't say.
        if cargo_replay_args and cargo_replay_enabled(build_preset_dir) != (rust == "cargo-replay"):
            reconfigure_args = ["cmake", "-S", LADYBIRD_SOURCE_DIR, "-B", build_preset_dir] + cargo_replay_args
            run_command(reconfigure_args, exit_on_failure=True)
        return build_preset_dir

    validate_cmake_version()

    if not staged_deps:
        (cc, cxx) = pick_host_compiler(platform, cc, cxx)

    config_args = [
        "cmake",
        "--preset",
        preset,
        "-S",
        LADYBIRD_SOURCE_DIR,
        "-B",
        build_preset_dir,
        f"-DCMAKE_C_COMPILER={cc}",
        f"-DCMAKE_CXX_COMPILER={cxx}",
    ]

    if staged_deps:
        config_args.extend(
            [
                "-DVCPKG_MANIFEST_INSTALL=OFF",
                f"-DVCPKG_TARGET_TRIPLET={vcpkg_triplet}",
                f"-DVCPKG_HOST_TRIPLET={vcpkg_triplet}",
            ]
        )

    if platform.host_system == HostSystem.Linux and platform.host_architecture == HostArchitecture.AArch64:
        config_args.extend(configure_skia_jemalloc())

    config_args.extend(cargo_replay_args)

    # FIXME: Improve error reporting for vcpkg install failures
    # https://github.com/LadybirdBrowser/ladybird/blob/master/Documentation/BuildInstructionsLadybird.md#unable-to-find-a-build-program-corresponding-to-ninja
    run_command(config_args, exit_on_failure=True)

    return build_preset_dir


def cargo_replay_enabled(build_dir: Path) -> Optional[bool]:
    """Whether the build directory was configured to build Rust from a recording, or None where it doesn't say, as one
    configured before there was a choice doesn't, which configures as the default when CMake runs again."""
    cache = build_dir.joinpath("CMakeCache.txt")
    if not cache.exists():
        return None
    match = re.search(r"^LADYBIRD_CARGO_REPLAY:BOOL=(\S+)$", cache.read_text(), re.MULTILINE)
    if match is None:
        return None
    return match.group(1).upper() in ("ON", "1", "TRUE", "YES", "Y")


def configure_skia_jemalloc() -> list[str]:
    # NOTE: The resource module is only available on Unix, see the "Availability" section at
    # https://docs.python.org/3/library/resource.html. Given Windows never calls this function, we import locally
    # instead.
    import resource

    page_size = resource.getpagesize()
    gn = shutil.which("gn") or None

    # https://github.com/LadybirdBrowser/ladybird/issues/261
    if page_size != 4096 and gn is None:
        print("GN not found! Please build GN from source and put it in $PATH", file=sys.stderr)
        sys.exit(1)

    cmake_args = []
    pkg_config = shutil.which("pkg-config") or None

    if pkg_config:
        cmake_args.append(f"-DPKG_CONFIG_EXECUTABLE={pkg_config}")

    user_vars_cmake_module = Path("Meta", "CMake", "vcpkg", "user-variables.cmake")
    user_vars_cmake_module.parent.mkdir(parents=True, exist_ok=True)

    with open(user_vars_cmake_module, "w") as f:
        f.writelines(
            [
                f"set(PKGCONFIG {pkg_config})\n",
                f"set(GN {gn})\n",
                "\n",
            ]
        )

    return cmake_args


def configure_build_env(platform: Platform, preset: str, jobs: Optional[str] = None) -> tuple[Path, Path]:
    ladybird_main_source_dir = find_main_ladybird_source_dir()

    os.environ["LADYBIRD_SOURCE_DIR"] = str(LADYBIRD_SOURCE_DIR)
    os.environ["LADYBIRD_MAIN_SOURCE_DIR"] = str(ladybird_main_source_dir)

    build_root_dir = LADYBIRD_SOURCE_DIR / "Build"
    main_build_root_dir = ladybird_main_source_dir / "Build"

    BUILD_PRESETS = {
        "All_Debug": build_root_dir / "alldebug",
        "Debug": build_root_dir / "debug",
        "Distribution": build_root_dir / "distribution",
        "Fuzzers": build_root_dir / "fuzzers",
        "Release": build_root_dir / "release",
        "Sanitizer": build_root_dir / "sanitizer",
        "ThreadSanitizer": build_root_dir / "tsan",
    }

    VCPKG_PRESETS = {
        "All_Debug": main_build_root_dir / "vcpkg-debug",
        "Debug": main_build_root_dir / "vcpkg-debug",
        "Distribution": main_build_root_dir / "vcpkg-distribution",
        "Fuzzers": main_build_root_dir / "vcpkg-distribution",
        "Release": main_build_root_dir / "vcpkg-release",
        "Sanitizer": main_build_root_dir / "vcpkg-sanitizer",
        "ThreadSanitizer": main_build_root_dir / "vcpkg-release",
    }

    build_preset_dir = BUILD_PRESETS.get(preset, None)
    vcpkg_preset_dir = VCPKG_PRESETS.get(preset, None)

    if not build_preset_dir or not vcpkg_preset_dir:
        print(f'Unknown build preset "{preset}"', file=sys.stderr)
        sys.exit(1)

    os.environ["PATH"] += os.pathsep + str(vcpkg_preset_dir)
    os.environ["VCPKG_ROOT"] = str(vcpkg_preset_dir)

    if jobs:
        os.environ["VCPKG_MAX_CONCURRENCY"] = jobs

    needs_system_binaries = platform.host_architecture == HostArchitecture.riscv64 or (
        platform.host_system == HostSystem.Linux and platform.host_architecture == HostArchitecture.AArch64
    )
    if needs_system_binaries:
        # vcpkg does not ship prebuilt tool binaries for riscv64 or arm64 Linux and refuses to build
        # ports on these hosts without this flag. With it set vcpkg uses the system provided CMake and
        # Ninja binaries but still downloads, builds and uses its own pinned gn, meson and pkg-config.
        os.environ["VCPKG_FORCE_SYSTEM_BINARIES"] = "1"

    return build_preset_dir, vcpkg_preset_dir


def validate_cmake_version():
    cmake_install_message = "Please install CMake version 3.30 or newer."

    cmake_version_output = run_command(["cmake", "--version"], return_output=True, exit_on_failure=True)
    assert cmake_version_output

    version_match = re.search(r"version\s+(\d+)\.(\d+)\.(\d+)?", cmake_version_output)
    if not version_match:
        print(f"Unable to determine CMake version. {cmake_install_message}", file=sys.stderr)
        sys.exit(1)

    major = int(version_match.group(1))
    minor = int(version_match.group(2))
    patch = int(version_match.group(3))

    if major < 3 or (major == 3 and minor < 30):
        print(f"CMake version {major}.{minor}.{patch} is too old. {cmake_install_message}", file=sys.stderr)
        sys.exit(1)


def find_main_ladybird_source_dir() -> Path:
    """
    Detects if this checkout is a git worktree and, if so, finds the main worktree to be used for a shared vcpkg build.
    """
    git_path = LADYBIRD_SOURCE_DIR / ".git"
    if not git_path.is_file():
        return LADYBIRD_SOURCE_DIR

    with open(git_path, "r") as git_file:
        git_root = git_file.read()

    segments = git_root.split(":", 1)
    if len(segments) != 2:
        return LADYBIRD_SOURCE_DIR

    main_worktree = Path(segments[1].strip())
    main_worktree = main_worktree.parent.parent

    # Detect whether the main worktree is a full clone or a bare clone. In full clones, the current main worktree path
    # should be the ".git" directory. If anyone has a very unusual git layout, we could instead parse the git config
    # file (main_worktree / "config") to detect if the main worktree is bare.
    return main_worktree.parent if main_worktree.name == ".git" else main_worktree


def is_running_under_coding_agent() -> bool:
    return "CLAUDECODE" in os.environ or "CODEX_SANDBOX" in os.environ


def build_main(build_dir: Path, jobs: Optional[str], target: Optional[str] = None, args: Optional[list[str]] = None):
    build_args = ["ninja", "-C", str(build_dir)]

    if is_running_under_coding_agent():
        build_args.append("--quiet")

    if not jobs:
        jobs = os.environ.get("MAKEJOBS", None)
    if jobs:
        build_args.extend(["-j", jobs])

    if target:
        build_args.append(target)

    if args:
        build_args.append("--")
        build_args.extend(args)

    run_command(build_args, exit_on_failure=True)


def test_main(build_dir: Path, preset: str, jobs: Optional[str], pattern: Optional[str]):
    test_args = [
        "ctest",
        "--preset",
        preset,
        "--output-on-failure",
        "--test-dir",
        str(build_dir),
    ]

    if jobs:
        test_args.extend(["--parallel", jobs])
    elif "CTEST_PARALLEL_LEVEL" not in os.environ:
        test_args.append("--parallel")

    if pattern:
        test_args.extend(["-R", pattern])

    run_command(test_args, exit_on_failure=True)


# The executables of these targets have other names, which share a prefix so that tools like pgrep find all of them.
HELPER_EXECUTABLE_NAMES = {
    "AudioServer": "ladybird-audio",
    "CameraServer": "ladybird-camera",
    "Compositor": "ladybird-gpu",
    "CrashSymbolizer": "ladybird-symbolizer",
    "Hub": "ladybird-hub",
    "ImageDecoder": "ladybird-image",
    "MediaServer": "ladybird-media",
    "ProcessReaper": "ladybird-reaper",
    "RequestServer": "ladybird-net",
    "ScreenCaptureServer": "ladybird-screen",
    "SystemProbe": "ladybird-probe",
    "VideoDecoderServer": "ladybird-video",
    "WebContent": "ladybird-render",
    "WebDriver": "ladybird-driver",
    "WebRTCClient": "ladybird-webrtc",
}


def executable_path(host_system: HostSystem, build_dir: Path, target: str) -> Path:
    name = HELPER_EXECUTABLE_NAMES.get(target, target)
    if host_system == HostSystem.macOS and (target == "ladybird" or target in HELPER_EXECUTABLE_NAMES):
        return build_dir.joinpath("bin", "Ladybird.app", "Contents", "MacOS", name)
    # Elsewhere, the helpers are built into libexec, except on Windows, where everything is next to the browser.
    if host_system != HostSystem.Windows and target in HELPER_EXECUTABLE_NAMES and target != "WebDriver":
        return build_dir.joinpath("libexec", name)
    return build_dir.joinpath("bin", name)


def run_main(host_system: HostSystem, build_dir: Path, target: str, args: list[str]):
    run_args = [str(executable_path(host_system, build_dir, target))]

    run_args.extend(args)

    if host_system == HostSystem.Windows:
        os.environ["LADYBIRD_ATTACH_CONSOLE"] = "1"

    try:
        run_command(run_args, exit_on_failure=True)
    except FileNotFoundError:
        print(f"Executable not found: {run_args[0]}. Build the target before running it.", file=sys.stderr)
        sys.exit(1)


def debug_main(host_system: HostSystem, build_dir: Path, target: str, debugger: str, debugger_commands: list[str]):
    debuggers = ["gdb", "lldb"]
    if debugger not in debuggers or not shutil.which(debugger):
        print("Please install gdb or lldb!", file=sys.stderr)
        sys.exit(1)

    gdb_args = [debugger]
    for cmd in debugger_commands:
        gdb_args.extend(["-ex" if debugger == "gdb" else "-o", cmd])

    if target == "ladybird" and host_system == HostSystem.macOS:
        gdb_args.append(str(build_dir.joinpath("bin", "Ladybird.app")))
    elif host_system == HostSystem.Windows:
        gdb_args.append(str(build_dir.joinpath("bin", HELPER_EXECUTABLE_NAMES.get(target, target) + ".exe")))
    else:
        gdb_args.append(str(executable_path(host_system, build_dir, target)))

    run_command(gdb_args, exit_on_failure=True)


def profile_main(host_system: HostSystem, build_dir: Path, target: str, args: list[str]):
    if not shutil.which("valgrind"):
        print("Please install valgrind", file=sys.stderr)
        sys.exit(1)

    valgrind_args = ["valgrind", "--tool=callgrind", "--instr-atstart=yes"]

    if target == "ladybird" and host_system == HostSystem.macOS:
        valgrind_args.append(str(build_dir.joinpath("bin", "Ladybird.app")))
    else:
        valgrind_args.append(str(executable_path(host_system, build_dir, target)))

    valgrind_args.extend(args)

    run_command(valgrind_args, exit_on_failure=True)


def clean_main(platform: Platform, preset: str):
    build_preset_dir, _ = configure_build_env(platform, preset)
    shutil.rmtree(str(build_preset_dir), ignore_errors=True)

    user_vars_cmake_module = LADYBIRD_SOURCE_DIR.joinpath("Meta", "CMake", "vcpkg", "user-variables.cmake")
    user_vars_cmake_module.unlink(missing_ok=True)


def addr2line_main(build_dir, target: str, program: str, addresses: list[str]):
    if not shutil.which(program):
        print(f"Please install {program}!", file=sys.stderr)
        sys.exit(1)

    executable_name = HELPER_EXECUTABLE_NAMES.get(target, target)
    binary_file_path = None
    for root, _, files in os.walk(build_dir):
        if executable_name in files:
            candidate = Path(root) / executable_name
            # Links may point at an installed build, whose addresses differ from this build's.
            if not candidate.is_symlink() and os.access(candidate, os.X_OK):
                binary_file_path = str(candidate)

    if not binary_file_path:
        print(f'Unable to find binary target "{target}" in build directory "{build_dir}"', file=sys.stderr)
        sys.exit(1)

    addr2line_args = [
        program,
        "-o" if program == "atos" else "-e",
        binary_file_path,
    ]
    addr2line_args.extend(addresses)

    run_command(addr2line_args, exit_on_failure=True)


if __name__ == "__main__":
    main()
