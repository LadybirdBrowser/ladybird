// Object.prototype.toString of an object, called as a method or through Function.prototype.call, is what the cache of
// the object's shape knows, which a runtime helper reads without a native frame.

const toString = Object.prototype.toString;
const objects = [{}, { a: 1 }, []];
function viaCall(n) {
    let length = 0;
    for (let i = 0; i < n; ++i) length += toString.call(objects[i % 3]).length;
    return length;
}
jit.prepare(viaCall);
viaCall(30);
jit.compile(viaCall);
if (viaCall(3) !== 44) throw new Error("wrong length");

// CHECK-FUNCTION: viaCall
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeToString
// CHECK-NOT: CallNative

const object = { b: 1 };
function viaMethod(n) {
    let length = 0;
    for (let i = 0; i < n; ++i) length += object.toString().length;
    return length;
}
jit.prepare(viaMethod);
viaMethod(30);
jit.compile(viaMethod);
if (viaMethod(2) !== 30) throw new Error("wrong length");

// CHECK-FUNCTION: viaMethod
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeToString
// CHECK-NOT: CallNative

function viaLocaleString(object) {
    return object.toLocaleString();
}
jit.prepare(viaLocaleString);
viaLocaleString(object);
jit.compile(viaLocaleString);
if (viaLocaleString(object) !== "[object Object]") throw new Error("wrong conversion");
if (viaLocaleString({ toString: () => 42 }) !== 42) throw new Error("missed override");

// CHECK-FUNCTION: viaLocaleString
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeToLocaleString
// CHECK-NOT: CallNative
