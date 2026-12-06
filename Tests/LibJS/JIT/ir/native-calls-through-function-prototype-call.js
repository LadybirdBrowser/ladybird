// OPTIONS: inline-depth=1
// REQUIRES: native-calls

// A call through Function.prototype.call that forwarded every call to one native function calls that function
// directly, with the arguments call passes it, behind checks of the callee and of its `this` value.

const toString = Object.prototype.toString;
const push = Array.prototype.push;

function toType(object) {
    return toString.call(object);
}
jit.prepare(toType);
for (let i = 0; i < 10; ++i) toType({});
jit.compile(toType);
if (toType([]) !== "[object Array]") throw new Error("wrong type of an array");
if (toType(null) !== "[object Null]") throw new Error("wrong type of null");
const tagged = { [Symbol.toStringTag]: "Tagged" };
if (toType(tagged) !== "[object Tagged]") throw new Error("wrong type of a tagged object");

// Calls without arguments pass undefined as the `this` value.
function typeOfNothing() {
    return toString.call();
}
jit.prepare(typeOfNothing);
for (let i = 0; i < 10; ++i) typeOfNothing();
jit.compile(typeOfNothing);
if (typeOfNothing() !== "[object Undefined]") throw new Error("wrong type of undefined");

// The other arguments are the native function's arguments.
function pushTwo(array, a, b) {
    return push.call(array, a, b);
}
jit.prepare(pushTwo);
for (let i = 0; i < 10; ++i) pushTwo([], 1, 2);
jit.compile(pushTwo);
const array = [0];
if (pushTwo(array, 1, 2) !== 3 || array.join() !== "0,1,2") throw new Error("wrong push");

// In an inlined callee, the call runs without the frames of the inlined calls it is in.
function typeOf(object) {
    return toString.call(object);
}
function countArrays(objects) {
    let count = 0;
    for (let i = 0; i < objects.length; i++) {
        if (typeOf(objects[i]) === "[object Array]") count++;
    }
    return count;
}
const objects = [[], {}, [], 1];
jit.prepare(countArrays);
jit.prepare(typeOf);
for (let i = 0; i < 10; ++i) countArrays(objects);
jit.compile(countArrays);
if (countArrays(objects) !== 2) throw new Error("wrong count");

// A replaced Function.prototype.call is what the call calls.
function callOf(f, object) {
    return f.call(object);
}
jit.prepare(callOf);
for (let i = 0; i < 10; ++i) callOf(toString, {});
jit.compile(callOf);
if (callOf(toString, []) !== "[object Array]") throw new Error("wrong type through call");
if (callOf(Object.prototype.valueOf, array) !== array) throw new Error("wrong function called");
const originalCall = Function.prototype.call;
Function.prototype.call = function () {
    return "replaced";
};
const result = callOf(toString, []);
Function.prototype.call = originalCall;
if (result !== "replaced") throw new Error("replaced call not called");

// CHECK-FUNCTION: toType
// CHECK-PASS: graph building
// CHECK-NOT: CallSlowPath Call
// CHECK: CallNative @{{[^ ]+}} through call

// CHECK-FUNCTION: typeOfNothing
// CHECK-PASS: graph building
// CHECK: CallNative @{{[^ ]+}} through call

// CHECK-FUNCTION: pushTwo
// CHECK-PASS: graph building
// CHECK: CallNative @{{[^ ]+}} through call

// CHECK-FUNCTION: countArrays
// CHECK-PASS: graph building
// CHECK: CallNative @e1:{{[0-9]+}} through call without inlined frames
