// Compiled C++ keeps unsigned integers in int32 values, and converts them where their value matters by adding 2^32 to
// the negative ones. That is the conversion of the bits to a double, without a branch, and comparisons of such values
// compare the bits. A value that is never negative stays the int32 it is.

function uint(value) {
    if (value >= 0) return value;
    return 4294967296 + value;
}
let words = new Uint16Array(8);
function convert(value) {
    return uint(value | 0) * 0.5;
}
function compare(a, b) {
    return uint(a | 0) < uint(b | 0) ? 1 : 2;
}
function compareWords(a, b) {
    return uint(words[a & 7]) < uint(words[b & 7]) ? 1 : 2;
}
for (let f of [convert, compare, compareWords]) {
    jit.prepare(f);
    for (let i = 0; i < 40; ++i) {
        uint(i - 20);
        f(i, 3);
        f(-i, 3);
    }
    jit.compile(f);
}
if (convert(-1) !== 2147483647.5) throw new Error("wrong conversion");
if (compare(1, -1) !== 1 || compare(-1, 1) !== 2) throw new Error("wrong comparison");

// CHECK-FUNCTION: convert
// CHECK-PASS: uint32 conversions
// CHECK: Uint32ToFloat64
// CHECK-PASS: dead code elimination
// CHECK-NOT: BranchInt32
// CHECK-NOT: Float64Add
// CHECK: Uint32ToFloat64
// CHECK-NOT: BranchInt32
// CHECK: frame states:

// NB: The exit of the check of the second argument needs the first conversion.
// CHECK-FUNCTION: compare
// CHECK-PASS: dead code elimination#2
// CHECK-NOT: Float64LessThan
// CHECK: Int32Below
// CHECK: frame states:

// CHECK-FUNCTION: compareWords
// CHECK-PASS: dead code elimination
// CHECK-NOT: ToFloat64
// CHECK: Int32{{Below|LessThan}}
// CHECK-NOT: ToFloat64
// CHECK: frame states:
