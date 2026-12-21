// A call through Function.prototype.call of a builtin with a runtime helper calls the helper, with call's first
// argument as the builtin's `this` value and its other arguments as the builtin's arguments.

const proto = { p: 1 };
const create = Object.create;
function createThroughCall(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) total += create.call(null, proto).p;
    return total;
}
jit.prepare(createThroughCall);
createThroughCall(30);
jit.compile(createThroughCall);
if (createThroughCall(3) !== 3) throw new Error("wrong create");

// CHECK-FUNCTION: createThroughCall
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectCreate
// CHECK-NOT: CallNative

function target() {
    return this.x;
}
function other() {
    return -this.x;
}
const bind = Function.prototype.bind;
function bindThroughCall(f, n) {
    let total = 0;
    for (let i = 0; i < n; ++i) total += bind.call(f, { x: i })();
    return total;
}
jit.prepare(bindThroughCall);
bindThroughCall(target, 30);
jit.compile(bindThroughCall);
// NB: The function bound is call's `this` value.
if (bindThroughCall(target, 4) !== 6) throw new Error("wrong bind");
if (bindThroughCall(other, 4) !== -6) throw new Error("wrong bind of another function");

// CHECK-FUNCTION: bindThroughCall
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeBind
