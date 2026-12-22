// Object.defineProperty and Reflect.defineProperty of the realm of the code call their runtime helpers, without a
// native frame.

function getter() {
    return 7;
}
function defineData(i) {
    const object = {};
    Object.defineProperty(object, "x", { value: i, writable: true, enumerable: true, configurable: true });
    return object.x;
}
function defineAccessor() {
    const object = {};
    Object.defineProperty(object, "y", { get: getter, configurable: true });
    return object;
}
function reflectDefine(i) {
    const object = {};
    return Reflect.defineProperty(object, "z", { value: i });
}
jit.prepare(defineData);
jit.prepare(defineAccessor);
jit.prepare(reflectDefine);
for (let i = 0; i < 10; ++i) {
    defineData(i);
    defineAccessor();
    reflectDefine(i);
}
jit.compile(defineData);
jit.compile(defineAccessor);
jit.compile(reflectDefine);
if (defineData(3) !== 3 || defineAccessor().y !== 7 || reflectDefine(1) !== true) throw new Error("wrong result");

// CHECK-FUNCTION: defineData
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty ({{[^,]+}}, {{v[0-9]+}}, {{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: defineAccessor
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: reflectDefine
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ReflectDefineProperty
// CHECK-COUNT-0: CallNative

// Calls without attributes call the builtin, which throws.
function defineWithoutAttributes() {
    try {
        return Object.defineProperty({}, "x");
    } catch {
        return null;
    }
}
jit.prepare(defineWithoutAttributes);
for (let i = 0; i < 10; ++i) defineWithoutAttributes();
jit.compile(defineWithoutAttributes);
if (defineWithoutAttributes() !== null) throw new Error("wrong result");

// CHECK-FUNCTION: defineWithoutAttributes
// CHECK-PASS: frame initialization
// CHECK-NOT: CallIntrinsic ObjectDefineProperty
// CHECK: CallNative
