// OPTIONS: stress-osr
// Bounds checks of indices that a counted loop's induction variable keeps within the count go away. The counter that
// an on-stack replacement entry brings is checked against the loop's bound once where it enters instead.

const heap = new Int32Array(4096);
function fill(value) {
    value = value | 0;
    let i = 0;
    do {
        heap[(400 + (i << 2)) >> 2] = value;
        i = (i + 1) | 0;
    } while ((i | 0) != 1024);
}
jit.prepare(fill);
for (let k = 0; k < 10; ++k) fill(k);
jit.compile(fill);

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:4096)
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:1024)
// CHECK: loop:
// CHECK-NOT: CheckBounds
// CHECK: StoreElementAt

// The first two accesses cover the offsets in between, even for wrapping additions.
function inside(i) {
    i |= 0;
    return (heap[i] + heap[(i + 3) | 0] + heap[(i + 1) | 0] + heap[(i + 2) | 0]) | 0;
}

// A check of i+1 alone still admits i = -1.
function below(i) {
    i |= 0;
    return heap[(i + 1) | 0] + heap[i];
}
jit.prepare(inside);
jit.prepare(below);
for (let i = 0; i < 10; ++i) {
    inside(i);
    below(i);
}
jit.compile(inside);
jit.compile(below);
heap.set([1, 2, 4, 8], 4092);
if (inside(4092) !== 15 || !Number.isNaN(below(-1))) throw new Error("wrong range");

// CHECK-FUNCTION: inside
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds
// CHECK-NOT: CheckBounds
// CHECK: Return

// CHECK-FUNCTION: below
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds

// A bound on a shifted index covers the whole group of bytes, even
// when the first byte isn't aligned. The last access is in a successor.
function byteOffsets(i) {
    i |= 0;
    const sum = (heap[i >> 2] + heap[(i + 12) >> 2]) | 0;
    if (i & 1) return (sum + heap[(i + 4) >>> 2]) | 0;
    return sum;
}

function belowBytes(i) {
    i |= 0;
    return heap[(i + 4) >> 2] + heap[i >> 2];
}

// A check in the other arm of the branch says nothing about this one.
function separatePaths(i) {
    i |= 0;
    if (i & 1) return heap[i >> 2] + heap[(i + 12) >> 2];
    return heap[(i + 4) >> 2];
}

// An index that is shifted first and then added to has the same base as one
// that is only shifted.
function elementOffsets(i) {
    const p = i >> 2;
    return heap[p] + heap[p + 3] + heap[p + 1] + heap[(i + 8) >> 2];
}

for (const f of [byteOffsets, belowBytes, separatePaths, elementOffsets]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (byteOffsets(4092 * 4 + 3) !== 11 || !Number.isNaN(belowBytes(-1))) throw new Error("wrong byte range");
if (separatePaths(4095 * 4) !== undefined) throw new Error("missing bounds check");

// CHECK-FUNCTION: byteOffsets
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: belowBytes
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds

// CHECK-FUNCTION: separatePaths
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-3: CheckBounds

// CHECK-FUNCTION: elementOffsets
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: CheckBounds
