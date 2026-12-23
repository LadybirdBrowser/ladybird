// Elements of Uint8Array and Uint16Array are never negative, so tests of their sign are constants.

const bytes = new Uint8Array(16).fill(200);
function isNegative(i) {
    return bytes[i & 15] < 0 ? 1 : 2;
}
jit.prepare(isNegative);
for (let i = 0; i < 40; ++i) isNegative(i);
jit.compile(isNegative);
if (isNegative(3) !== 2) throw new Error("wrong result");

// CHECK-FUNCTION: isNegative
// CHECK-PASS: dead code elimination
// CHECK-NOT: Int32LessThan
// CHECK: Return
// CHECK-NOT: Int32LessThan
// CHECK: frame states:
