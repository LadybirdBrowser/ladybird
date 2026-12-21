// BigInt(value), BigInt.asIntN and BigInt.asUintN call their runtime
// helpers without a native frame.

function wrap(bits, value) {
    return BigInt.asIntN(bits, BigInt.asUintN(64, BigInt(value)));
}
jit.prepare(wrap);
for (let i = 0; i < 10; ++i) wrap(8, i);
jit.compile(wrap);

// CHECK-FUNCTION: wrap
// CHECK-PASS: graph building
// CHECK: CallIntrinsic BigIntConstructor
// CHECK: CallIntrinsic BigIntAsUintN
// CHECK: CallIntrinsic BigIntAsIntN
// CHECK-NOT: CallNative

if (wrap(8, 255) !== -1n || wrap(64, -1) !== -1n) throw new Error("wrong BigInts");
