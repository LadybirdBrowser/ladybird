// Function.prototype.bind of the realm of the code calls its runtime helper, without a native frame, for a this value
// and any number of arguments to bind. An absent this value is the empty value, and the arguments are as many as the
// call passes.

function target(a, b) {
    return a + b + this.x;
}
const self = { x: 1 };
function bindOne(i) {
    return target.bind(self, i);
}
function bindNone() {
    return target.bind();
}
function bindFour(i) {
    return target.bind(self, i, i, i, i);
}
jit.prepare(bindOne);
jit.prepare(bindNone);
jit.prepare(bindFour);
for (let i = 0; i < 10; ++i) {
    bindOne(i);
    bindNone();
    bindFour(i);
}
jit.compile(bindOne);
jit.compile(bindNone);
jit.compile(bindFour);
const bound = bindOne(2);
if (bound(3) !== 6 || bound.length !== 1 || bound.name !== "bound target") throw new Error("wrong bound function");
const boundFour = bindFour(2);
if (boundFour() !== 5 || boundFour.length !== 0) throw new Error("wrong bound function");

// CHECK-FUNCTION: bindOne
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind ({{[^,]+}}, {{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: bindNone
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind ({{[^,]+}}, #empty)
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: bindFour
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind ({{[^,]+}}, {{[^,]+}}, {{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// Binding a target with another prototype may change the shape of that prototype, so a read of it after the call
// checks that the code is still valid (its shape is stable) instead of trusting the check before the call.
const prototype = Object.setPrototypeOf({ x: 1 }, Function.prototype);
const withPrototype = Object.setPrototypeOf(function () {}, prototype);
function bindAndRead() {
    const before = prototype.x;
    withPrototype.bind(null);
    return before + prototype.x;
}
jit.prepare(bindAndRead);
for (let i = 0; i < 10; ++i) bindAndRead();
jit.compile(bindAndRead);
if (bindAndRead() !== 2) throw new Error("wrong result");

// CHECK-FUNCTION: bindAndRead
// CHECK-PASS: dead code elimination
// CHECK: CheckShape {{.*}} ([[P:#0x[0-9a-f]+]],
// CHECK: LoadNamed +0 ([[P]],
// CHECK: CallIntrinsic FunctionPrototypeBind
// CHECK: AssumeValid
// CHECK-NEXT: LoadNamed +0 ([[P]],

// The bound arguments go on the native stack from wherever they are, so many distinct ones need no registers; past the
// most the helper takes, the call stays a native call.
const names = count => Array.from({ length: count }, (_, index) => "v" + index).join(", ");
(0, eval)("function bind32(f, t, " + names(32) + ") { return f.bind(t, " + names(32) + "); }");
(0, eval)("function bind33(f, t, " + names(33) + ") { return f.bind(t, " + names(33) + "); }");
const values = Array.from({ length: 33 }, (_, index) => index);
jit.prepare(bind32);
jit.prepare(bind33);
for (let i = 0; i < 10; ++i) {
    bind32(target, null, ...values);
    bind33(target, null, ...values);
}
jit.compile(bind32);
jit.compile(bind33);
if (bind32(target, null, ...values).length !== 0 || bind33(target, null, ...values).length !== 0)
    throw new Error("wrong length");

// CHECK-FUNCTION: bind32
// CHECK-PASS: graph building
// CHECK: CallIntrinsic FunctionPrototypeBind

// CHECK-FUNCTION: bind33
// CHECK-PASS: graph building
// CHECK-COUNT-0: CallIntrinsic
