// Only the value on the edge out of the loop needs a tag. Its use is
// an input of the merge with the string, which the loop doesn't dominate.
function sumIfPresent(values) {
    let sum = "empty";
    if (values.length) {
        sum = 0;
        for (let i = 0; i < values.length; ++i) sum += values[i];
    }
    return sum;
}
const values = new Float32Array([0.75, 2, 1.5]);
const empty = new Float32Array(0);
jit.prepare(sumIfPresent);
for (let i = 0; i < 16; ++i) sumIfPresent(i & 1 ? values : empty);
jit.compile(sumIfPresent);
if (sumIfPresent(values) !== 4.25 || sumIfPresent(empty) !== "empty") throw new Error("wrong sum");

// CHECK-FUNCTION: sumIfPresent
// CHECK-PASS: frame initialization
// CHECK: loop:
// CHECK: [[SUM:v[0-9]+]]:float64 = Phi
// CHECK-NOT: BoxFloat64
// CHECK: BranchInt32LessThan {{.*}} -> {{b[0-9]+}}, [[EXIT:b[0-9]+]]
// CHECK: [[EXIT]] <-
// CHECK-NEXT: [[BOX:v[0-9]+]] = BoxFloat64 ([[SUM]])
// CHECK: = Phi ({{.*}}, [[BOX]])

// The output array needs the boxed accumulator on every iteration.
function partialSums(values, output) {
    let sum = 0;
    for (let i = 0; i < values.length; ++i) {
        output[i] = sum;
        sum += values[i];
    }
    return sum;
}
const output = [0, 0, 0];
jit.prepare(partialSums);
for (let i = 0; i < 16; ++i) partialSums(values, output);
jit.compile(partialSums);
if (partialSums(values, output) !== 4.25 || output[2] !== 2.75) throw new Error("wrong partial sum");

// CHECK-FUNCTION: partialSums
// CHECK-PASS: frame initialization
// CHECK: loop:
// CHECK: [[TOTAL:v[0-9]+]]:float64 = Phi
// CHECK: = BoxFloat64 ([[TOTAL]])
// CHECK: BranchInt32LessThan
