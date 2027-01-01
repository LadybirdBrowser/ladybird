// new Object() of the Object constructor of the code's realm allocates the object like an empty object literal.

function make(i) {
    const object = new Object();
    object.x = i;
    return object;
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make(i);
jit.compile(make);
if (make(5).x !== 5) throw new Error("wrong object");

// CHECK-FUNCTION: make
// CHECK-PASS: frame initialization
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: AllocateObject
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: Return

function callEmpty() {
    return Object();
}
jit.prepare(callEmpty);
for (let i = 0; i < 20; ++i) callEmpty();
jit.compile(callEmpty);
if (callEmpty() === callEmpty() || Object.getPrototypeOf(callEmpty()) !== Object.prototype) throw new Error("empty");

// CHECK-FUNCTION: callEmpty
// CHECK-PASS: frame initialization
// CHECK: AllocateObject
// CHECK-COUNT-0: CallSlowPath
// CHECK-COUNT-0: CallNative

function constructNull() {
    return new Object(null);
}
jit.prepare(constructNull);
for (let i = 0; i < 20; ++i) constructNull();
jit.compile(constructNull);
if (constructNull() === constructNull()) throw new Error("shared");

// CHECK-FUNCTION: constructNull
// CHECK-PASS: frame initialization
// CHECK: AllocateObject
// CHECK-COUNT-0: CallSlowPath
// CHECK-COUNT-0: CallNative

function constructMixed(value) {
    return new Object(value);
}
jit.prepare(constructMixed);
for (let i = 0; i < 20; ++i) constructMixed(i % 2 ? null : {});
jit.compile(constructMixed);
const input = {};
if (
    constructMixed(input) !== input ||
    constructMixed(1).valueOf() !== 1 ||
    constructMixed(null) === constructMixed(null)
)
    throw new Error("mixed");

// CHECK-FUNCTION: constructMixed
// CHECK-PASS: frame initialization
// CHECK: AllocateObject
// CHECK: ToObject
