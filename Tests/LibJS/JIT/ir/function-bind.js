// Function.prototype.bind of the realm of the code calls its runtime helper, without a native frame, for a this value
// and up to three arguments to bind. Absent ones are the empty value.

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

// CHECK-FUNCTION: bindOne
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind ({{[^,]+}}, {{[^,]+}}, {{v[0-9]+}}, #empty, #empty)
// CHECK-NOT: CallNative

// CHECK-FUNCTION: bindNone
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind ({{[^,]+}}, #empty, #empty, #empty, #empty)
// CHECK-NOT: CallNative

// CHECK-FUNCTION: bindFour
// CHECK-PASS: frame initialization
// CHECK-NOT: CallIntrinsic FunctionPrototypeBind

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
