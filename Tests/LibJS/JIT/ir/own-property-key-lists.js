// Reflect.ownKeys and Object.getOwnPropertySymbols of the realm of the code call their runtime helpers, without a
// native frame.

const s = Symbol("s");
const objects = [
    { a: 1, [s]: 2 },
    { 0: 1, b: 2 },
];
function keys(i) {
    const object = objects[i & 1];
    return [Reflect.ownKeys(object), Object.getOwnPropertySymbols(object)];
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys(i);
jit.compile(keys);
if (keys(0)[0].length !== 2 || keys(0)[1][0] !== s || keys(1)[0].length !== 2 || keys(1)[1].length !== 0)
    throw new Error("wrong result");

// CHECK-FUNCTION: keys
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ReflectOwnKeys ({{[^,]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic ObjectGetOwnPropertySymbols ({{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative
