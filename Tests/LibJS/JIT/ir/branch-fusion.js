// A comparison whose only use is a branch is fused into the branch.

function sign(a, b) {
    if (a < b) return -1;
    return 1;
}
jit.prepare(sign);
for (let i = 0; i < 10; ++i) sign(i, 5);
jit.compile(sign);

// CHECK-FUNCTION: sign
// CHECK-PASS: dead code elimination#2
// CHECK: [[LESS:v[0-9]+]]:bool = Int32LessThan ([[A:v[0-9]+]], [[B:v[0-9]+]])
// CHECK-NEXT: BranchBool ([[LESS]])
// CHECK-PASS: branch fusion
// CHECK-NOT: Int32LessThan
// CHECK: BranchInt32LessThan ([[A]], [[B]]) -> b{{[0-9]+}}, b{{[0-9]+}}

// A comparison of one value with a constant that only branches use fuses with each of them, wherever they are.

function repeated(a, b) {
    let s = 0;
    if (a <= 1) s = b;
    if (a <= 1) s = (s + 1) | 0;
    return s;
}
jit.prepare(repeated);
for (let i = 0; i < 10; ++i) repeated(i, 5);
jit.compile(repeated);

// CHECK-FUNCTION: repeated
// CHECK-PASS: branch fusion
// CHECK-NOT: = Int32LessThanEquals
// CHECK-COUNT-2: BranchInt32LessThanEquals ({{v[0-9]+}}, #i32:1)

console.log(sign(1, 2), repeated(0, 5), repeated(1, 5), repeated(2, 5));
