// Object.getOwnPropertyNames of the realm of the code calls its runtime helper, without a native frame.

const objects = [{ a: 1 }, { b: 2, c: 3 }];
function names(i) {
    return Object.getOwnPropertyNames(objects[i & 1]);
}
jit.prepare(names);
for (let i = 0; i < 10; ++i) names(i);
jit.compile(names);
if (names(0).length !== 1 || names(1).length !== 2) throw new Error("wrong result");

// CHECK-FUNCTION: names
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectGetOwnPropertyNames ({{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative
