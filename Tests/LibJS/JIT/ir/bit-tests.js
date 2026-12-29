// Branches on the bits common to two int32s can test them directly.
function anyBits(x, mask) {
    if (x & mask) return x;
    return 42;
}
function noBits(x) {
    if ((x & 255) === 0) return 7;
    return x;
}
function alsoUsed(x) {
    const low = x & 255;
    if (low) return low;
    return 42;
}
for (const f of [anyBits, noBits, alsoUsed]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, 5);
    jit.compile(f);
}

// CHECK-FUNCTION: anyBits
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Int32BitwiseAnd
// CHECK: BranchInt32TestNonZero

// CHECK-FUNCTION: noBits
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: Int32BitwiseAnd
// CHECK: BranchInt32TestZero ({{v[0-9]+}}, #i32:255)

// CHECK-FUNCTION: alsoUsed
// CHECK-PASS: frame initialization
// CHECK: [[LOW:v[0-9]+]]:int32 = Int32BitwiseAnd
// CHECK: BranchInt32StrictlyInequals ([[LOW]], #i32:0)

if (anyBits(-1, -2147483648) !== -1 || anyBits(8, 4) !== 42) throw new Error("register mask");
if (noBits(256) !== 7 || noBits(-1) !== -1) throw new Error("constant mask");
if (alsoUsed(258) !== 2 || alsoUsed(256) !== 42) throw new Error("shared AND");
