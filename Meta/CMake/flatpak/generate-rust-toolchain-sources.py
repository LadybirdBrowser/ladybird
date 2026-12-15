#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# Generate rust-toolchain-sources.json for Flatpak builds from rust-toolchain.toml.
# Run this script whenever the Rust toolchain changes.

import argparse
import json
import re
import sys
import urllib.request

from pathlib import Path
from typing import Any

script_dir = Path(__file__).parent
repo_root = script_dir / ".." / ".." / ".."
toolchain_path = repo_root / "rust-toolchain.toml"
out_path = script_dir / "rust-toolchain-sources.json"

CHANNEL_URL = "https://static.rust-lang.org/dist/channel-rust-{version}.toml"

# The Rust target of each architecture that the Flatpak is built for.
TARGETS = {
    "x86_64": "x86_64-unknown-linux-gnu",
    "aarch64": "aarch64-unknown-linux-gnu",
}

# The rust module of the manifest runs the installer of each of these components.
COMPONENTS = ["rustc", "cargo", "rust-std"]


def pinned_version() -> str:
    match = re.search(r'^channel = "([0-9]+\.[0-9]+\.[0-9]+)"$', toolchain_path.read_text(), re.MULTILINE)
    if not match:
        print("rust-toolchain.toml has to pin a Rust release, such as 1.98.0, for the Flatpak to build with.")
        sys.exit(1)
    return match.group(1)


def archive_name(component: str, version: str, target: str) -> str:
    return f"{component}-{version}-{target}.tar.xz"


def fetch_channel(version: str) -> dict[str, Any]:
    if sys.version_info >= (3, 11):
        import tomllib

        with urllib.request.urlopen(CHANNEL_URL.format(version=version)) as response:
            return tomllib.loads(response.read().decode())

    sys.exit("Generating rust-toolchain-sources.json needs Python 3.11 or newer.")


def generate(version: str) -> str:
    channel = fetch_channel(version)

    sources: list[dict[str, Any]] = []
    for arch, target in TARGETS.items():
        for component in COMPONENTS:
            package = channel["pkg"][component]["target"][target]
            if not package.get("available") or not package["xz_url"].endswith(archive_name(component, version, target)):
                raise RuntimeError(f"Rust {version} has no {component} archive for {target}")
            sources.append(
                {
                    "type": "archive",
                    "url": package["xz_url"],
                    "sha256": package["xz_hash"],
                    "dest": component,
                    "only-arches": [arch],
                }
            )

    return json.dumps(sources, indent=4) + "\n"


def matches(version: str) -> bool:
    if not out_path.exists():
        return False
    expected = {
        (arch, component, archive_name(component, version, target))
        for arch, target in TARGETS.items()
        for component in COMPONENTS
    }
    actual = {
        (arch, source["dest"], source["url"].rsplit("/", 1)[-1])
        for source in json.loads(out_path.read_text())
        for arch in source["only-arches"]
    }
    return actual == expected


def main():
    parser = argparse.ArgumentParser(
        description="Generate rust-toolchain-sources.json for Flatpak builds from rust-toolchain.toml."
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="only check that rust-toolchain-sources.json names the Rust release of rust-toolchain.toml, without "
        "downloading anything or writing it",
    )
    args = parser.parse_args()

    version = pinned_version()
    if args.check:
        if not matches(version):
            script = Path(__file__).resolve().relative_to(repo_root.resolve())
            print(f"{out_path.name} does not match rust-toolchain.toml; run {script} to update it.")
            sys.exit(1)
        return

    out_path.write_text(generate(version))
    print(f"Generated {out_path}")


if __name__ == "__main__":
    main()
