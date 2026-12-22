// Object.getOwnPropertyDescriptor of the realm of the code calls its runtime helper, without a native frame. The helper
// changes nothing that compiled code caches, so a read of the object after the call reuses the value read before.

const object = { a: 1, b: 2 };
function describe(key) {
    const before = object.a;
    const descriptor = Object.getOwnPropertyDescriptor(object, key);
    return before + object.a + descriptor.value;
}
jit.prepare(describe);
for (let i = 0; i < 10; ++i) describe("b");
jit.compile(describe);
if (describe("b") !== 4) throw new Error("wrong result");

// CHECK-FUNCTION: describe
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectGetOwnPropertyDescriptor ({{[^,]+}}, {{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: describe
// CHECK-PASS: dead code elimination
// CHECK: LoadNamed +0 ([[OBJECT:#0x[0-9a-f]+]],
// CHECK: CallIntrinsic ObjectGetOwnPropertyDescriptor ({{[^,]+}}, [[OBJECT]],
// CHECK-NOT: LoadNamed +0 ([[OBJECT]],
// CHECK: Return
