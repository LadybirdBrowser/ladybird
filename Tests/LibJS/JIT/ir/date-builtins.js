// Date.now() reads the system clock through the runtime, without a native
// frame. Every call reads the time anew: two calls never merge, and none
// leaves its loop.

function elapsed(n) {
    const start = Date.now();
    let last = start;
    for (let i = 0; i < n; ++i) last = Date.now();
    return last - start;
}
jit.prepare(elapsed);
for (let i = 0; i < 10; ++i) elapsed(4);
jit.compile(elapsed);
if (typeof elapsed(4) !== "number") throw new Error("no number");

// CHECK-FUNCTION: elapsed
// CHECK-PASS: loop invariant code motion
// CHECK-NOT: CallNative
// CHECK: CallFloat64DateNow
// CHECK: loop:
// CHECK: CallFloat64DateNow
