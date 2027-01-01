// The truthiness of an int32 value compares it with 0, without boxing it.

function elementOr(data, i) {
    return data[i] || 65536;
}
const data = new Uint16Array([0, 1, 2]);
jit.prepare(elementOr);
for (let i = 0; i < 10; ++i) elementOr(data, i % 3);
jit.compile(elementOr);
if (elementOr(data, 0) !== 65536 || elementOr(data, 2) !== 2) throw new Error("wrong truthiness");

// CHECK-FUNCTION: elementOr
// CHECK-PASS: frame initialization
// CHECK: [[ELEMENT:v\d+]]:int32 = LoadElementAt TypedArray(Uint16)
// CHECK-NOT: BranchTruthy
// CHECK: BranchInt32StrictlyInequals ([[ELEMENT]], #i32:0)

// A symbol is always truthy. A BigInt is truthy exactly when it is nonzero.
function branch(value) {
    return value ? 1 : 0;
}
function negate(value) {
    return !value;
}
jit.prepare(branch);
jit.prepare(negate);
for (let i = 0; i < 10; ++i) {
    branch(i);
    negate(i);
}
jit.compile(branch);
jit.compile(negate);
for (const value of [Symbol(), 1n, -1n, 1n << 256n, -(1n << 256n), Object(0n)]) {
    if (branch(value) !== 1 || negate(value) !== false) throw new Error("expected a truthy value");
}
for (const value of [0n, -0n, BigInt("000"), 1n - 1n]) {
    if (branch(value) !== 0 || negate(value) !== true) throw new Error("expected a falsy value");
}

// CHECK-FUNCTION: branch
// CHECK-PASS: frame initialization
// CHECK: BranchTruthy
// CHECK-COUNT-0: ToBoolean
// CHECK-FUNCTION: negate
// CHECK-PASS: frame initialization
// CHECK: BranchTruthy
// CHECK-COUNT-0: ToBoolean
