// Named reads from proxies call the trap directly or load the target's property when there is no trap.
// Sites that saw other objects do neither.

const padding = "never = never * 2 + 1;".repeat(300);
const makeHandler = new Function(
    `let never = 0; return { get(target, key) { if (!this) { ${padding} } return target[key]; } };`
);
const proxy = new Proxy({ value: 1 }, makeHandler());

function readProxy(o) {
    return o.value;
}
jit.prepare(readProxy);
for (let i = 0; i < 20; ++i) readProxy(proxy);
jit.compile(readProxy);

// CHECK-FUNCTION: readProxy
// CHECK-PASS: graph building
// CHECK: LoadProxyTarget
// CHECK: CallDirect
// CHECK-SAME: for a proxy
// CHECK-NOT: CallSlowPath GetById

const forwarding = new Proxy({ value: 3 }, {});
function readForwarded(o) {
    return o.value;
}
jit.prepare(readForwarded);
for (let i = 0; i < 20; ++i) readForwarded(forwarding);
jit.compile(readForwarded);

// CHECK-FUNCTION: readForwarded
// CHECK-PASS: graph building
// CHECK: LoadProxyHandler
// CHECK: LoadProxyTarget
// CHECK: LoadNamed
// CHECK-NOT: CallSlowPath GetById

const Base = new Function(
    `let never = 0; return class { get(target, key) { if (!this) { ${padding} } return target[key]; } };`
)();
class Derived extends Base {}
const inheriting = [new Proxy({ value: 1 }, new Derived()), new Proxy({ value: 2 }, new Derived())];

function readInheriting(o) {
    return o.value;
}
jit.prepare(readInheriting);
for (let i = 0; i < 20; ++i) readInheriting(inheriting[i % 2]);
jit.compile(readInheriting);

// CHECK-FUNCTION: readInheriting
// CHECK-PASS: graph building
// CHECK: LoadProxyHandler
// CHECK: LoadProxyTarget
// CHECK: CallDirect
// CHECK-SAME: for a proxy
// CHECK-NOT: CallSlowPath GetById

const read = o => o.value;
function readInlined(o) {
    return read(o) + 1;
}
jit.prepare(readInlined);
for (let i = 0; i < 20; ++i) readInlined(proxy);
jit.compile(readInlined);

// CHECK-FUNCTION: readInlined
// CHECK-PASS: graph building
// CHECK: LoadProxyTarget
// CHECK: CallDirect
// CHECK-SAME: for a proxy
// CHECK-NOT: CallSlowPath GetById

function readMixed(o) {
    return o.value;
}
jit.prepare(readMixed);
for (let i = 0; i < 20; ++i) {
    readMixed({ value: 1 });
    readMixed(proxy);
}
jit.compile(readMixed);

// CHECK-FUNCTION: readMixed
// CHECK-PASS: graph building
// CHECK-NOT: LoadProxyTarget
