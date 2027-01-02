// OPTIONS: inline-depth=0

// More arguments than registers, including frame slots, computed values,
// constants and repeated arguments.
function method() {
    "use strict";
    return this.bias + arguments.length + arguments[0] + arguments[14] + arguments[33];
}

function call(object, a, b, c, d, e, f) {
    return object.run(
        a,
        b,
        c,
        d,
        e,
        f,
        a + 1,
        b + 1,
        c + 1,
        d + 1,
        e + 1,
        f + 1,
        a + 2,
        b + 2,
        c + 2,
        d + 2,
        e + 2,
        f + 2,
        a + 3,
        b + 3,
        c + 3,
        d + 3,
        e + 3,
        f + 3,
        0,
        1,
        2,
        3,
        a,
        b,
        c,
        d,
        e,
        f
    );
}

const object = { run: method, bias: 100 };
jit.prepare(call);
for (let i = 0; i < 10; ++i) call(object, i, 2, 3, 4, 5, 6);
jit.compile(call);
if (call(object, 1, 2, 3, 4, 5, 6) !== 146) throw new Error("wrong arguments");

// The call stub reads the same arguments on a callee mismatch.
object.run = function other() {
    return this.bias + ":" + Array.from(arguments).join(",");
};
const result = call(object, 1, 2, 3, 4, 5, 6);
if (result !== "100:1,2,3,4,5,6,2,3,4,5,6,7,3,4,5,6,7,8,4,5,6,7,8,9,0,1,2,3,1,2,3,4,5,6") throw new Error(result);
if (jit.exitCount(call)) throw new Error("exited instead of taking the call stub");

// CHECK-FUNCTION: call
// CHECK-PASS: graph building
// CHECK: CallDirect @{{[0-9]+}} of target
