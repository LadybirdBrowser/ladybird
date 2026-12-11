// Calls to different closures of one function can inline its code, but must read the environment of the actual callee.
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
for (let i = 0; i < 50; ++i) {
    invoke(first, i);
    invoke(second, i);
}
jit.compile(invoke);
if (invoke(first, 1) !== 6 || invoke(second, 1) !== 8) throw new Error("wrong captured offset");
if (invoke(makeAdder(11), 2) !== 13) throw new Error("wrong offset for a fresh closure");
if (invoke(x => x * 2, 3) !== 6) throw new Error("wrong function");

// CHECK-FUNCTION: invoke
// CHECK-PASS: graph building
// CHECK: CheckClosure
// CHECK-COUNT-0: CallDirect
