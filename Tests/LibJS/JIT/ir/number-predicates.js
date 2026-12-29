// Number.isFinite, Number.isInteger, Number.isSafeInteger and isFinite of doubles compile to arithmetic and
// comparisons of the double, without calls.

function count(values) {
    let total = 0;
    for (const value of values) {
        if (Number.isFinite(value)) total += 1;
        if (Number.isInteger(value)) total += 2;
        if (Number.isSafeInteger(value)) total += 4;
        if (isFinite(value)) total += 8;
    }
    return total;
}
const values = [0.5, 2.5, -0, NaN, Infinity, 2 ** 53, 7.5, -3.25];
jit.prepare(count);
for (let i = 0; i < 10; ++i) count(values);
jit.compile(count);
if (count(values) !== 62) throw new Error("wrong predicates");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
// CHECK: Float64Sub
// CHECK: Float64Trunc
// CHECK: Float64Trunc ([[NUMBER:v[0-9]+]])
// CHECK: Float64Abs ([[NUMBER]])
// CHECK: Float64LessThanEquals
// CHECK: BranchInt32TestNonZero
// CHECK-NOT: CallNative

// The Number functions never coerce their argument, and give false for other values inline, without exiting.

function countMixed(values) {
    let total = 0;
    for (const value of values) {
        if (Number.isFinite(value)) total += 1;
        if (Number.isInteger(value)) total += 2;
        if (Number.isSafeInteger(value)) total += 4;
    }
    return total;
}
const mixed = [1, "2", 2.5, "x", NaN, 2 ** 53, undefined, {}];
jit.prepare(countMixed);
for (let i = 0; i < 10; ++i) countMixed(mixed);
jit.compile(countMixed);
if (countMixed(mixed) !== 11) throw new Error("wrong predicates of mixed values");

// CHECK-FUNCTION: countMixed
// CHECK-PASS: frame initialization
// CHECK-NOT: CheckNumber
// CHECK: Float64Trunc
// CHECK-NOT: CheckNumber
// CHECK-NOT: CallNative
