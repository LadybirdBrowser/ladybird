// OPTIONS: inline-depth=1

// A native call can take more arguments than fit in registers without first storing them in the caller's frame.
// Use computed arguments, constants and an argument of the caller, including values repeated after other arguments.
function makeString(f, x, y) {
    return f(x, x + 1, x + 2, x + 3, x + 4, x + 5, x + 6, x + 7, x + 8, x + 9, x + 10, x + 11, 33, y, x);
}
jit.prepare(makeString);
for (let i = 0; i < 10; ++i) makeString(String.fromCharCode, i, 50);
jit.compile(makeString);
if (makeString(String.fromCharCode, 65, 63) !== "ABCDEFGHIJKL!?A") throw new Error("wrong native arguments");

// A different callee reads all the arguments from the frame.
function join(...args) {
    return args.join();
}
if (makeString(join, 1, 0) !== "1,2,3,4,5,6,7,8,9,10,11,12,33,0,1") throw new Error("wrong slow path arguments");

// CHECK-FUNCTION: makeString
// CHECK-PASS: graph building
// CHECK: CallNative
// CHECK-COUNT-0: storing operands

// A call through Function.prototype.call in an inlined callee can run without the inlined frame too.
const push = Array.prototype.push;
function append(a, x, y) {
    return push.call(a, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y, x, y);
}
function appendValues(a, x, y) {
    return append(a, x, y);
}
jit.prepare(appendValues);
for (let i = 0; i < 10; ++i) appendValues([], i, 1);
jit.compile(appendValues);
const array = [0];
if (appendValues(array, 7, 9) !== 33 || array.join() !== "0" + ",7,9".repeat(16))
    throw new Error("wrong arguments through call");
let threw = false;
try {
    appendValues(Object.freeze([]), 7, 9);
} catch (e) {
    threw = e instanceof TypeError;
}
if (!threw) throw new Error("missing exception from push");

// CHECK-FUNCTION: appendValues
// CHECK-PASS: graph building
// CHECK: CallNative @{{[^ ]+}} through call without inlined frames
