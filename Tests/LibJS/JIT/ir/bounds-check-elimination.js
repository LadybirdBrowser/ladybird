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
