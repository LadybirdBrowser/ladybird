#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# Cover the 512 GiB of a 39-bit address space and a tighter limit where the process heap must shrink to leave room
# for the GC object region, the primitive storage cage and the parser's work area.

import argparse
import resource
import subprocess
import tempfile


def run_test(js_binary, limit_gib):
    def limit_address_space():
        _, hard_limit = resource.getrlimit(resource.RLIMIT_AS)
        soft_limit = limit_gib * 1024**3
        if hard_limit != resource.RLIM_INFINITY:
            soft_limit = min(soft_limit, hard_limit)
        resource.setrlimit(resource.RLIMIT_AS, (soft_limit, hard_limit))

    with tempfile.NamedTemporaryFile("w", suffix=".js") as script:
        script.write("const array = new Uint8Array(1 << 20); array[array.length - 1] = 7; console.log(array.at(-1));\n")
        script.flush()
        result = subprocess.run(
            [js_binary, script.name], capture_output=True, text=True, timeout=60, preexec_fn=limit_address_space
        )
    assert result.returncode == 0, f"js with {limit_gib} GiB limit exited with {result.returncode}: {result.stderr}"
    assert result.stdout.strip() == "7", result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("js_binary")
    args = parser.parse_args()
    for limit in (512, 128):
        run_test(args.js_binary, limit)
