// The bounds check of values[index] settles a branch on a comparison from before the check.
function read(values, index) {
    const pastEnd = index >= values.length;
    const value = values[index];
    return pastEnd ? -1 : value;
}

// An access that can be skipped proves nothing about the index at the merge.
function readIf(values, index, enabled) {
    const pastEnd = index >= values.length;
    const value = enabled ? values[index] : 0;
    return pastEnd ? -1 : value;
}

// The bounds check can move out of the loop, ahead of the branch guarding the access.
function sumFrom(values, index, weights) {
    let sum = 0;
    for (let i = 0; i < weights.length; ++i) {
        if (values.length <= index) continue;
        sum += values[index] * weights[i];
    }
    return sum;
}

const weights = [2, 4, 5];
const values = [10, 11, 12];
jit.prepare(read);
jit.prepare(readIf);
jit.prepare(sumFrom);
for (let i = 0; i < 10; ++i) {
    read(values, i % 3);
    readIf(values, i % 3, i % 2 === 0);
    sumFrom(values, i % 3, weights);
}
jit.compile(read);
jit.compile(readIf);
jit.compile(sumFrom);

// CHECK-FUNCTION: read
// CHECK-PASS: loop invariant code motion
// CHECK: Int32GreaterThanEquals
// CHECK: CheckBounds
// CHECK: BranchBool
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK-NOT: BranchBool

// CHECK-FUNCTION: readIf
// CHECK-PASS: bounds check elimination
// CHECK: [[PAST:v[0-9]+]]:bool = Int32GreaterThanEquals
// CHECK: CheckBounds
// CHECK: BranchBool ([[PAST]])

// CHECK-FUNCTION: sumFrom
// CHECK-PASS: loop invariant code motion
// CHECK: [[SKIP:v[0-9]+]]:bool = Int32LessThanEquals
// CHECK: CheckBounds
// CHECK: BranchBool ([[SKIP]])
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: BranchBool
// CHECK-NOT: BranchBool

if (read(values, 2) !== 12 || read(values, 3) !== -1) throw new Error("Incorrect branch after an access");
if (readIf(values, 3, false) !== -1) throw new Error("Incorrect branch after a skipped access");
if (sumFrom(values, 1, weights) !== 121 || sumFrom(values, 3, weights) !== 0) throw new Error("Incorrect sum");
