#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# Typed array accesses in the interpreter, the profiling interpreter, and JIT code find their elements in the smaller
# primitive storage cage of a small address space, which LIBGC_PRIMITIVE_STORAGE_CAGE_GIB forces.

import argparse
import os
import subprocess
import tempfile

SCRIPT = """
function fill(array) {
    for (let i = 0; i < array.length; ++i)
        array[i] = i * 3;
}
function sum(array) {
    let total = 0;
    for (let i = 0; i < array.length; ++i)
        total += array[i];
    return total;
}
let totals = [];
for (const Type of [Uint8Array, Int16Array, Int32Array, Float32Array, Float64Array]) {
    let total = 0;
    for (let round = 0; round < 200; ++round) {
        const array = new Type(1000);
        fill(array);
        total += sum(array);
    }
    totals.push(total);
}
console.log(...totals);
"""


def expected_totals():
    totals = []
    for wrap in [256, 1 << 16, None, None, None]:
        total = 0
        for i in range(1000):
            value = i * 3
            if wrap == 256:
                value %= 256
            elif wrap == 1 << 16:
                value = (value + (1 << 15)) % (1 << 16) - (1 << 15)
            total += value
        totals.append(str(total * 200))
    return " ".join(totals)


def run_test(js_binary):
    with tempfile.NamedTemporaryFile("w", suffix=".js", delete=False) as script:
        script.write(SCRIPT)
    try:
        environment = dict(os.environ, LIBGC_PRIMITIVE_STORAGE_CAGE_GIB="16")
        result = subprocess.run([js_binary, script.name], capture_output=True, text=True, timeout=120, env=environment)
    finally:
        os.unlink(script.name)
    assert result.returncode == 0, f"js exited with {result.returncode}: {result.stderr}"
    assert result.stdout.strip() == expected_totals(), result.stdout


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("js_binary")
    args = parser.parse_args()
    run_test(args.js_binary)
