// Dynamic attributes and accessors still call the runtime helper.

function getter() {
    return 7;
}
function defineDynamic(i, writable) {
    return Object.defineProperty({}, "x", { value: i, writable });
}
function defineAccessor() {
    const object = {};
    Object.defineProperty(object, "y", { get: getter, configurable: true });
    return object;
}
for (const f of [defineDynamic, defineAccessor]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i, true);
    jit.compile(f);
}
if (defineDynamic(3, false).x !== 3 || defineAccessor().y !== 7) throw new Error("wrong result");

// CHECK-FUNCTION: defineDynamic
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: defineAccessor
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty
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

// Missing descriptor fields keep the attributes of an existing property.
// Changing them still needs the defineProperty helper.
function updateLiteral(i) {
    return Object.defineProperty({ a: 10, b: 20 }, "b", { value: i });
}
function preserveLiteral(i) {
    return Object.defineProperty({ x: i }, "x", { configurable: true });
}
function reconfigureLiteral(i) {
    return Object.defineProperty({ a: 10, b: 20 }, "b", { value: i, writable: false });
}
for (const f of [updateLiteral, preserveLiteral, reconfigureLiteral]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}
if (!Reflect.set(updateLiteral(3), "b", 2) || Reflect.set(reconfigureLiteral(4), "b", 5))
    throw new Error("wrong property");
const preserved = Object.getOwnPropertyDescriptor(preserveLiteral(42), "x");
if (preserved.value !== 42 || !preserved.writable || !preserved.enumerable || !preserved.configurable)
    throw new Error("changed property");

// A missing field on the descriptor can start resolving through its prototype.
let reads = 0;
Object.defineProperty(Object.prototype, "value", {
    configurable: true,
    get() {
        ++reads;
        return 17;
    },
});
try {
    if (preserveLiteral(42).x !== 17 || reads !== 1) throw new Error("missed inherited value");
} finally {
    delete Object.prototype.value;
}

// CHECK-FUNCTION: updateLiteral
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: AllocateObject
// CHECK: StoreNamed +1
// CHECK-COUNT-0: CallIntrinsic ObjectDefineProperty

// CHECK-FUNCTION: preserveLiteral
// CHECK-PASS: frame initialization
// CHECK-COUNT-1: AllocateObject
// CHECK-COUNT-0: StoreNamed
// CHECK-COUNT-0: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: reconfigureLiteral
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty
