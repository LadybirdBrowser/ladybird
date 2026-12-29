// The effective count is always in [0, 31]. Shifting by a nonzero count clears the sign bit, while shifting
// a negative number by 32 can still give a result outside the int32 range.

function highByte(x) {
    return x >>> 56;
}
function unsigned(x) {
    return x >>> 32;
}
function masked(x, n) {
    x |= 0;
    return (x << (n & 31)) ^ (x >> (n & 15));
}
for (const f of [highByte, unsigned, masked]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, i);
    jit.compile(f);
}

// CHECK-FUNCTION: highByte
// CHECK-PASS: graph building
// CHECK: Int32WrappingUnsignedRightShift

// CHECK-FUNCTION: unsigned
// CHECK-PASS: frame initialization
// CHECK: Int32UnsignedRightShift

// CHECK-FUNCTION: masked
// CHECK-PASS: frame initialization
// CHECK-NOT: Int32BitwiseAnd
// CHECK: Int32LeftShift
// CHECK: Int32BitwiseAnd ({{v[0-9]+}}, #i32:15)
// CHECK: Int32RightShift

if (highByte(-1) !== 255 || unsigned(-1) !== 4294967295 || masked(2, 48) !== 131074) {
    throw new Error("Wrong shift result");
}
