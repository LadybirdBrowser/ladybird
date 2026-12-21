// Function.prototype.toString of a function, called as a method or through Function.prototype.call, runs its steps
// through a runtime helper without a native frame.

const toString = Function.prototype.toString;
function f(a) {
    return a;
}
const functions = [f, Math.max];
function viaMethod(n) {
    let length = 0;
    for (let i = 0; i < n; ++i) length += functions[i % 2].toString().length;
    return length;
}
jit.prepare(viaMethod);
viaMethod(30);
jit.compile(viaMethod);
if (viaMethod(2) !== f.toString().length + Math.max.toString().length) throw new Error("wrong length");

// CHECK-FUNCTION: viaMethod
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeToString
// CHECK-NOT: CallNative

function viaCall(n) {
    let length = 0;
    for (let i = 0; i < n; ++i) length += toString.call(functions[i % 2]).length;
    return length;
}
jit.prepare(viaCall);
viaCall(30);
jit.compile(viaCall);
if (viaCall(2) !== viaMethod(2)) throw new Error("wrong length");

// CHECK-FUNCTION: viaCall
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic FunctionPrototypeToString
// CHECK-NOT: CallNative
