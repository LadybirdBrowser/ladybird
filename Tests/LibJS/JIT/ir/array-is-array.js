// Array.isArray is a boolean of whether its argument is an object with a magical length (an array), which a branch on
// it tests directly. Proxies exit, and the call checks them.

function kind(value) {
    return Array.isArray(value) ? 1 : 2;
}
jit.prepare(kind);
for (let i = 0; i < 10; ++i) {
    kind([]);
    kind({});
    kind(1);
}
jit.compile(kind);
if (kind([1, 2]) !== 1) throw new Error("an array is no array");
if (kind(new (class extends Array {})()) !== 1) throw new Error("an array of a subclass is no array");
if (kind(Array.prototype) !== 1) throw new Error("Array.prototype is no array");
if (kind({ length: 0 }) !== 2) throw new Error("an object is an array");
if (kind("array") !== 2) throw new Error("a string is an array");
if (kind(undefined) !== 2) throw new Error("undefined is an array");

// Proxies are arrays if their targets are, and throw if they are revoked.
function isArray(value) {
    return Array.isArray(value);
}
jit.prepare(isArray);
for (let i = 0; i < 10; ++i) {
    isArray([]);
    isArray({});
}
jit.compile(isArray);
if (isArray(new Proxy([], {})) !== true) throw new Error("a proxy of an array is no array");
if (isArray(new Proxy({}, {})) !== false) throw new Error("a proxy of an object is an array");
const { proxy, revoke } = Proxy.revocable([], {});
revoke();
let threw = false;
try {
    isArray(proxy);
} catch (error) {
    threw = error instanceof TypeError;
}
if (!threw) throw new Error("a revoked proxy did not throw");

// A replaced Array.isArray is what the call calls.
const originalIsArray = Array.isArray;
Array.isArray = () => "replaced";
const result = isArray([]);
Array.isArray = originalIsArray;
if (result !== "replaced") throw new Error("replaced Array.isArray not called");

// CHECK-FUNCTION: kind
// CHECK-PASS: graph building
// CHECK-COUNT-0: CallNative
// CHECK: BranchObject
// CHECK: BranchMagicalLength
// CHECK: BranchProxyObject
// CHECK: BoxBool
