// Elements of Uint8Array and Uint16Array are never negative and have few values: tests of their sign are constants,
// and so are the bounds checks of tables that have an entry for each value. As doubles, they compare like int32 values.

const bytes = new Uint8Array(16).fill(200);
const table = new Int32Array(256).fill(7);
function isNegative(i) {
    return bytes[i & 15] < 0 ? 1 : 2;
}
function lookUp(i) {
    return table[bytes[i & 15]];
}
for (let f of [isNegative, lookUp]) {
    jit.prepare(f);
    for (let i = 0; i < 40; ++i) f(i);
    jit.compile(f);
}
if (isNegative(3) !== 2 || lookUp(3) !== 7) throw new Error("wrong result");

// CHECK-FUNCTION: isNegative
// CHECK-PASS: dead code elimination
// CHECK-NOT: Int32LessThan
// CHECK: Return
// CHECK-NOT: Int32LessThan
// CHECK: frame states:

// CHECK-FUNCTION: lookUp
// CHECK-PASS: loop invariant code motion
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:256)
// CHECK-PASS: bounds check elimination
// CHECK-NOT: CheckBounds ({{v[0-9]+}}, #i32:256)
// CHECK: LoadElementAt TypedArray(Int32)
