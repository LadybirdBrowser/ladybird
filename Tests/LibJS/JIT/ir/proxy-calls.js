// REQUIRES: inline-allocation

// A call through a proxy checks its handler before inlining either the target or the apply trap.
function add(a, b) {
    return a + b;
}
const forwarded = new Proxy(add, {});
function callForwarded(f, x) {
    return f(x, 1);
}
jit.prepare(callForwarded);
for (let i = 0; i < 20; ++i) callForwarded(forwarded, i);
jit.compile(callForwarded);

// CHECK-FUNCTION: callForwarded
// CHECK-PASS: graph building
// CHECK: LoadProxyHandler
// CHECK-NOT: AllocateArray
// CHECK-NOT: CallSlowPath Call

const trapped = new Proxy(add, {
    apply(target, receiver, args) {
        return args;
    },
});
function callTrapped(f, x) {
    return f(x, 1);
}
jit.prepare(callTrapped);
for (let i = 0; i < 20; ++i) callTrapped(trapped, i);
jit.compile(callTrapped);

// CHECK-FUNCTION: callTrapped
// CHECK-PASS: graph building
// CHECK: LoadProxyHandler
// CHECK: AllocateArray with 2 elements
// CHECK-NOT: CallSlowPath Call
