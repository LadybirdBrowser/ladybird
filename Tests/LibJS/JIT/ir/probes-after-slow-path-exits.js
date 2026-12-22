// `hasOwnProperty.call` and `Array.isArray` keep their inline forms once an object the probe cannot tell about made
// them exit: they then take the call's slow path for such objects.

const hasOwnProperty = Object.prototype.hasOwnProperty;
function owns(object, key) {
    return hasOwnProperty.call(object, key);
}
jit.prepare(owns);
for (let i = 0; i < 10; ++i) owns({ a: 1 }, i % 2 ? "a" : "b");
jit.compile(owns);
const target = { a: 1 };
const proxy = new Proxy(target, {});
if (owns(proxy, "a") !== true) throw new Error("the proxy does not own a");
jit.discard(owns);
jit.compile(owns);
if (owns(proxy, "a") !== true || owns(proxy, "b") !== false || owns({ b: 2 }, "b") !== true)
    throw new Error("wrong ownership");
if (jit.exitCount(owns) !== 0) throw new Error("owns exited again");

// CHECK-FUNCTION: owns
// CHECK-PASS: frame initialization
// CHECK: [[HAS:v[0-9]+]] = ProbeHasOwnProperty
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK: CallSlowPath Call
// CHECK-COUNT-0: Exit SlowPath
// CHECK-COUNT-0: CallNative

function isArray(value) {
    return Array.isArray(value);
}
jit.prepare(isArray);
for (let i = 0; i < 10; ++i) isArray(i % 2 ? [] : {});
jit.compile(isArray);
if (isArray(new Proxy([], {})) !== true) throw new Error("a proxy of an array is no array");
jit.discard(isArray);
jit.compile(isArray);
if (isArray(new Proxy([], {})) !== true || isArray(new Proxy({}, {})) !== false || isArray([1]) !== true)
    throw new Error("wrong kinds");
if (jit.exitCount(isArray) !== 0) throw new Error("isArray exited again");

// CHECK-FUNCTION: isArray
// CHECK-PASS: frame initialization
// CHECK: BranchMagicalLength
// CHECK: BranchProxyObject
// CHECK: CallSlowPath Call
// CHECK-COUNT-0: Exit SlowPath
// CHECK-COUNT-0: CallNative
