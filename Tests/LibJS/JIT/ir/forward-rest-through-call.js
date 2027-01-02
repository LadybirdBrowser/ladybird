// The first explicit argument of Function.prototype.call becomes the receiver. The others precede
// the spread rest parameter, including when there are too many arguments for the call stub.

"use strict";

const receiver = { name: "target" };
function collect() {
    return this.name + ":" + arguments.length + ":" + arguments[0] + ":" + arguments[arguments.length - 1];
}
collect.call = Function.prototype.call;

function forward(f, ...args) {
    return f.call(receiver, ...args);
}
function withPrefix(f, ...args) {
    return f.call(receiver, "event", ...args);
}

for (const f of [collect, forward, withPrefix]) jit.prepare(f);
for (let i = 0; i < 10; ++i) {
    forward(collect, i);
    withPrefix(collect, i);
}
for (const f of [collect, forward, withPrefix]) jit.compile(f);

if (forward(collect) !== "target:0:undefined:undefined") throw new Error("empty list");
if (withPrefix(collect) !== "target:1:event:event") throw new Error("only the prefix");
for (const n of [1, 2, 15, 16, 17]) {
    const args = Array.from({ length: n }, (_, i) => i);
    if (forward(collect, ...args) !== `target:${n}:0:${n - 1}`) throw new Error("wrong forwarded arguments");
    if (withPrefix(collect, ...args) !== `target:${n + 1}:event:${n - 1}`) throw new Error("wrong prefix");
}

// Replace the method without changing the shape.
collect.call = function (first, ...args) {
    if (this !== collect || first !== receiver) throw new Error("wrong receiver");
    return args.join();
};
if (forward(collect, 1, 2) !== "1,2" || withPrefix(collect, 3, 4) !== "event,3,4") throw new Error("wrong call");

// CHECK-FUNCTION: forward
// CHECK-PASS: frame initialization
// CHECK: Generic CallWithRestArguments @{{[0-9]+}} calling builtin

// CHECK-FUNCTION: withPrefix
// CHECK-PASS: frame initialization
// CHECK: Generic CallWithRestArguments @{{[0-9]+}} calling builtin
