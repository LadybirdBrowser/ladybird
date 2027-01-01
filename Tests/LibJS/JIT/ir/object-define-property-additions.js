// REQUIRES: inline-allocation

// Constant named definitions on fresh objects become additions, so escape analysis
// can remove both objects if only the result of reading the property escapes.

function defineData(i) {
    const object = {};
    Object.defineProperty(object, "x", { value: i, writable: true, enumerable: true, configurable: true });
    return object.x;
}
function defineEscaping(i) {
    return Object.defineProperty({}, "x", { value: i });
}
function reflectDefine(i) {
    const object = {};
    return Reflect.defineProperty(object, "z", { value: i });
}
function appendToLiteral(i) {
    return Object.defineProperty({ a: 10, b: 20 }, "c", { value: i });
}
for (const f of [defineData, defineEscaping, reflectDefine, appendToLiteral]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (defineData(3) !== 3 || defineEscaping(4).x !== 4 || reflectDefine(1) !== true || appendToLiteral(6).c !== 6)
    throw new Error("wrong property");

// CHECK-FUNCTION: defineData
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: AllocateObject
// CHECK-COUNT-0: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative
// CHECK: Return ({{v[0-9]+}})

// CHECK-FUNCTION: defineEscaping
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: AllocateObject
// CHECK: AddNamed +0
// CHECK-COUNT-0: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: reflectDefine
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: AllocateObject
// CHECK-COUNT-0: CallIntrinsic ReflectDefineProperty
// CHECK: Return (#true)
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: appendToLiteral
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: AllocateObject
// CHECK: AddNamed +2
// CHECK-COUNT-0: CallIntrinsic ObjectDefineProperty
