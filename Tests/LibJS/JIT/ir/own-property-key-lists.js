// Reflect.ownKeys and Object.getOwnPropertySymbols of the realm of the code call their runtime helpers, without a
// native frame.

const s = Symbol("s");
const objects = [
    { a: 1, [s]: 2 },
    { 0: 1, b: 2 },
];
function keys(i) {
    const object = objects[i & 1];
    return Reflect.ownKeys(object).length * 10 + Object.getOwnPropertySymbols(object).length;
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys(i);
jit.compile(keys);
if (keys(0) !== 21 || keys(1) !== 20) throw new Error("wrong result");

// CHECK-FUNCTION: keys
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ReflectOwnKeys ({{[^,]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic ObjectGetOwnPropertySymbols ({{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative
