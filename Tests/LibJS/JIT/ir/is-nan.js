function globalCheck(value) {
    return isNaN(value);
}

function numberCheck(value) {
    return Number.isNaN(value);
}

for (const check of [globalCheck, numberCheck]) {
    jit.prepare(check);
    for (let i = 0; i < 10; ++i) check(i + 0.5);
    jit.compile(check);
    if (!check(NaN) || check(-0) || check(Infinity)) throw new Error("bad numeric result");
}
if (!globalCheck("abc") || numberCheck("abc")) throw new Error("bad coercion");

// CHECK-FUNCTION: globalCheck
// CHECK-PASS: graph building
// CHECK: CheckNumber
// CHECK: Float64StrictlyInequals

// CHECK-FUNCTION: numberCheck
// CHECK-PASS: graph building
// CHECK: TaggedEquals
