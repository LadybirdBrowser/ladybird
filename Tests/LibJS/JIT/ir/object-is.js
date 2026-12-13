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
