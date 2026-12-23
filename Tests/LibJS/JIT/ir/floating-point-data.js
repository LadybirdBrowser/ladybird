// The interpreter boxes integral doubles as int32 values, so arithmetic on float elements that were integral so far has
// int32 feedback. It computes with the doubles all the same, and does not exit once the elements are fractions.

let floats = new Float32Array(16).fill(2);
function combine(a, b) {
    let sum = floats[a & 15] + floats[b & 15];
    return sum * floats[a & 15] - 1;
}
jit.prepare(combine);
for (let i = 0; i < 40; ++i) combine(i, i + 1);
jit.compile(combine);
floats[0] = 0.5;
if (combine(0, 1) !== 0.25) throw new Error("wrong result");

// CHECK-FUNCTION: combine
// CHECK-PASS: dead code elimination
// CHECK-NOT: CheckFloat64Int32
// CHECK: Float64Add
// CHECK-NOT: CheckFloat64Int32
// CHECK: Float64Mul
// CHECK-NOT: CheckFloat64Int32
// CHECK: Float64Sub
