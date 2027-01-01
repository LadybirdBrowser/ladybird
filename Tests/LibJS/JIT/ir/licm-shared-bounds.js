// The two array limits are loop invariant. Check the loop limit against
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
// CHECK: CheckLoopLimit ([[N:v[0-9]+]], [[LIMIT]])
// CHECK: loop:
// CHECK: BranchInt32LessThan ([[I:v[0-9]+]], [[N]])
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I]])
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I]])
// CHECK-COUNT-0: CheckBounds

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
if (jit.exitSites(alternate).length) throw new Error("guarded distinct arrays");

// CHECK-FUNCTION: alternate
// CHECK-PASS: refinement removal
// CHECK-COUNT-2: CheckBounds
// CHECK-COUNT-2: Uint32Min

// A third array has its own count even after the first two share one.
function triple(a, b, c, n) {
    let v = 0;
    for (let i = 0; i < n; ++i) v += a[i] + b[i] + c[i];
    return v;
}
const a = new Uint8Array([1, 2, 3, 4]);
const b = new Uint16Array([5, 6, 7, 8]);
const c = new Int32Array([9, 10, 11, 12]);
jit.prepare(triple);
for (let i = 0; i < 16; ++i) triple(a, b, c, 4);
jit.compile(triple);
if (triple(a, b, c, 4) !== 78 || !Number.isNaN(triple(a, b, c.subarray(0, 3), 4))) throw new Error("short third array");

// CHECK-FUNCTION: triple
// CHECK-PASS: refinement removal
// CHECK-COUNT-2: CheckLoopLimit
// CHECK: loop:
// CHECK-NOT: CheckBounds
// CHECK: LoadElementAt TypedArray(Int32)

// Both arms need rows[i], even when short-circuiting the comparison
// skips the load of the old value.
function update(rows, reset, score, column, n) {
    for (let i = 0; i < n; ++i) {
        const value = score[i];
        if (reset[i] || value < rows[i][column]) rows[i][column] = value;
    }
}

const rows = [new Float32Array([0]), new Float32Array([10]), new Float32Array([0])];
const reset = new Uint8Array([1, 0, 0]);
const score = new Float32Array([10, 5, 10]);
jit.prepare(update);
for (let i = 0; i < 16; ++i) update(rows, reset, score, 0, 3);
jit.compile(update);
rows[0][0] = 0;
rows[1][0] = 10;
update(rows, reset, score, 0, 3);
if (rows[0][0] !== 10 || rows[1][0] !== 5 || rows[2][0] !== 0) throw new Error("conditional update");

// CHECK-FUNCTION: update
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I:v[0-9]+]])
// CHECK: LoadElementAt Packed ({{v[0-9]+}}, [[I]])
// CHECK-COUNT-0: CheckBounds ([[I]],

rows[0][0] = 1;
let threw = false;
try {
    update([rows[0]], reset, score, 0, 3);
} catch (error) {
    threw = error instanceof TypeError;
}
if (!threw || rows[0][0] !== 10) throw new Error("short rows");
