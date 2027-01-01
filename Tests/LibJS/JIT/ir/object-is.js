function sameValue(lhs, rhs) {
    return Object.is(lhs, rhs);
}
jit.prepare(sameValue);
for (let i = 0; i < 10; ++i) sameValue(i, i);
jit.compile(sameValue);

// CHECK-FUNCTION: sameValue
// CHECK-PASS: dead code elimination
// CHECK: SameValue

const shared = {};
if (!sameValue(shared, shared) || sameValue(shared, {})) throw new Error("identity");
if (!sameValue(NaN, NaN) || sameValue(+0, -0)) throw new Error("numbers");
if (!sameValue("abcde".repeat(4), "abcdeabcde".repeat(2))) throw new Error("strings");
if (!sameValue(1n << 70n, 2n ** 70n)) throw new Error("bigints");

function negativeZero(x) {
    return Object.is(x, -0);
}
function shortString(x) {
    return Object.is("foo", x);
}
function ints(x, y) {
    return Object.is(x | 0, y | 0);
}
for (const test of [negativeZero, shortString, ints]) {
    jit.prepare(test);
    for (let i = 0; i < 10; ++i) test(i, i);
    jit.compile(test);
}

// CHECK-FUNCTION: negativeZero
// CHECK-PASS: dead code elimination
// CHECK: TaggedEquals
// CHECK-COUNT-0: SameValue

// CHECK-FUNCTION: shortString
// CHECK-PASS: dead code elimination
// CHECK: StringEqualsValue
// CHECK-COUNT-0: SameValue

// CHECK-FUNCTION: ints
// CHECK-PASS: dead code elimination
// CHECK: Int32StrictlyEquals
// CHECK-COUNT-0: SameValue

if (negativeZero(0) || !negativeZero(-0)) throw new Error("zero sign");
if (!shortString(["f", "oo"].join("")) || shortString({ toString: () => "foo" })) throw new Error("string");
if (!ints(-1, 0xffffffff) || ints(1, 2)) throw new Error("int32");
