// A call compiled while its site had seen a single closure exits once it calls another closure of the same function.
// The recompile then inlines the function for all of its closures.
function makeAdder(offset) {
    return function add(value) {
        "use strict";
        return offset + value;
    };
}

function invoke(f, value) {
    return f(value);
}

const first = makeAdder(5);
const second = makeAdder(7);
jit.prepare(invoke);
for (let i = 0; i < 50; ++i) invoke(first, i);
jit.compile(invoke);
for (let i = 0; i < 50; ++i) {
    if (invoke(second, i) !== i + 7) throw new Error("wrong captured offset");
}
jit.compile(invoke);
if (invoke(first, 1) !== 6 || invoke(second, 1) !== 8) throw new Error("wrong captured offset");

// CHECK-FUNCTION: invoke
// CHECK-PASS: graph building
// CHECK: CheckClosure
// CHECK-NOT: Call{{Direct|SlowPath}}

// Once such a call calls another function too, recompiles do not inline it anymore.
function invokeAny(f, value) {
    return f(value);
}
jit.prepare(invokeAny);
for (let i = 0; i < 50; ++i) {
    invokeAny(first, i);
    invokeAny(second, i);
}
jit.compile(invokeAny);
for (let i = 0; i < 50; ++i) {
    if (invokeAny(x => x * 2, i) !== i * 2) throw new Error("wrong function");
}
jit.compile(invokeAny);
if (invokeAny(first, 1) !== 6 || invokeAny(x => x * 2, 3) !== 6) throw new Error("wrong result");

// CHECK-FUNCTION: invokeAny
// CHECK-PASS: graph building
// CHECK-NOT: CheckClosure
// CHECK: CallSlowPath Call
