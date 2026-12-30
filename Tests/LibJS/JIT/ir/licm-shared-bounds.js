// The two array limits are loop invariant. Check the index against
// their unsigned minimum so that either short array takes the exit.
function dot(a, b, n) {
    let result = 0;
    for (let i = 0; i < n; ++i) result += a[i] * b[i];
    return result;
}

const left = [1.5, 2.5, 3.5, 4.5];
const right = [1.25, 2.25, 3.25, 4.25];

jit.prepare(dot);
for (let i = 0; i < 16; ++i) dot(left, right, 4);
jit.compile(dot);
if (dot(left, right, 4) !== 38 || dot(left, [], 0) !== 0) throw new Error("dot product");
if (!Number.isNaN(dot(left, [1.25, 2.25], 4))) throw new Error("short second array");

// CHECK-FUNCTION: dot
// CHECK-PASS: refinement removal
// CHECK: [[LEFT:v[0-9]+]]:int32 = Uint32Min
// CHECK: [[RIGHT:v[0-9]+]]:int32 = Uint32Min
// CHECK: [[LIMIT:v[0-9]+]]:int32 = Uint32Min ([[LEFT]], [[RIGHT]])
// CHECK: loop:
// CHECK: CheckBounds ([[I:v[0-9]+]], [[LIMIT]])
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I]])
// CHECK-NOT: CheckBounds
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I]])
// CHECK-COUNT-1: CheckBounds

// Different paths can visit different indices of each array.
function alternate(a, b, n) {
    let result = 0;
    for (let i = 0; i < n; ++i) {
        if (i & 1) result += a[i];
        else result += b[i];
    }
    return result;
}

jit.prepare(alternate);
for (let i = 0; i < 16; ++i) alternate(left, right, 4);
jit.compile(alternate);
if (alternate(left, [1.25, 2.25, 3.25], 4) !== 11.5) throw new Error("untaken path");

// CHECK-FUNCTION: alternate
// CHECK-PASS: refinement removal
// CHECK-COUNT-2: CheckBounds
// CHECK-COUNT-2: Uint32Min
