// The inherited __proto__ getter on a primitive gives its wrapper's prototype under watchpoints.
function primitivePrototype(value) {
    return value.__proto__;
}
jit.prepare(primitivePrototype);
for (let i = 0; i < 20; ++i) primitivePrototype(i);
jit.compile(primitivePrototype);
if (primitivePrototype(1.25) !== Number.prototype) throw new Error("wrong wrapper prototype");
if (jit.exitCount(primitivePrototype)) throw new Error("exited for a number");

// CHECK-FUNCTION: primitivePrototype
// CHECK-PASS: frame initialization
// CHECK-NOT: ProbePropertyCache
// CHECK-NOT: CallNative
// CHECK-NOT: CallSlowPath
// CHECK: Return

Object.defineProperty(Number.prototype, "__proto__", { value: 42, configurable: true });
if (primitivePrototype(2) !== 42) throw new Error("missed shadowing");
delete Number.prototype.__proto__;
