#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# A process whose address space can't hold the whole primitive storage cage, as on a kernel with 39-bit virtual
# addresses, gets a smaller cage rather than aborting.

import argparse
import resource
import subprocess
import tempfile

# The 512 GiB of user address space that a 39-bit kernel gives a process.
ADDRESS_SPACE_LIMIT = 512 * 1024**3


def limit_address_space():
    _, hard_limit = resource.getrlimit(resource.RLIMIT_AS)
    soft_limit = ADDRESS_SPACE_LIMIT if hard_limit == resource.RLIM_INFINITY else min(ADDRESS_SPACE_LIMIT, hard_limit)
    resource.setrlimit(resource.RLIMIT_AS, (soft_limit, hard_limit))


def run_test(js_binary):
    with tempfile.NamedTemporaryFile("w", suffix=".js") as script:
        script.write("const array = new Uint8Array(1 << 20); array[array.length - 1] = 7; console.log(array.at(-1));\n")
        script.flush()
        result = subprocess.run(
            [js_binary, script.name], capture_output=True, text=True, timeout=60, preexec_fn=limit_address_space
        )
    assert result.returncode == 0, f"js exited with {result.returncode}: {result.stderr}"
    assert result.stdout.strip() == "7", result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("js_binary")
    args = parser.parse_args()
    run_test(args.js_binary)
