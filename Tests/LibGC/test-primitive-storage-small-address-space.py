#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# Cover the 512 GiB of a 39-bit address space and tighter limits, where the process heap, the GC object region, the
# primitive storage cage, and the work areas of the parser and of every thread that compiles all have to fit.

import argparse
import os
import resource
import subprocess
import tempfile

SCRIPT = """
const array = new Uint8Array(1 << 20);
array[array.length - 1] = 7;

const functions = [];
for (let n = 0; n < 200; ++n) {
    functions.push(new Function("a", `
        let sum = ${n};
        for (let i = 0; i < a.length; ++i) {
            sum = (sum * 31 + a[i] * ${n + 3}) | 0;
            if (sum & ${(n % 7) + 1}) sum ^= a[(i * 7) % a.length];
        }
        return { sum, both: [sum, a[0]] };
    `));
}
const numbers = Array.from({ length: 100 }, (_, i) => i);
let matches = 0;
for (let round = 0; round < 300; ++round) {
    for (const f of functions) f(numbers);
    if (new RegExp(`a(b+)${round}|x[yz]{2,5}`).test(`xabbb${round}`)) ++matches;
}
console.log(array.at(-1), matches);
"""


def run_test(js_binary, limit_gib):
    def limit_address_space():
        _, hard_limit = resource.getrlimit(resource.RLIMIT_AS)
        soft_limit = limit_gib * 1024**3
        if hard_limit != resource.RLIM_INFINITY:
            soft_limit = min(soft_limit, hard_limit)
        resource.setrlimit(resource.RLIMIT_AS, (soft_limit, hard_limit))

    with tempfile.NamedTemporaryFile("w", suffix=".js") as script:
        script.write(SCRIPT)
        script.flush()
        result = subprocess.run(
            [js_binary, script.name],
            capture_output=True,
            text=True,
            timeout=60,
            preexec_fn=limit_address_space,
            env=dict(os.environ, LIBJS_JIT="compile-threads=7"),
        )
    assert result.returncode == 0, f"js with {limit_gib} GiB limit exited with {result.returncode}: {result.stderr}"
    assert result.stdout.strip() == "7 300", result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("js_binary")
    args = parser.parse_args()
    for limit in (512, 256, 128):
        run_test(args.js_binary, limit)
