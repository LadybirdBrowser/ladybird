function lookupBoth(o, key) {
    return [o.__lookupGetter__(key), o.__lookupSetter__(key)];
}
const getter = () => 1;
const setter = () => {};
const parent = Object.defineProperty({}, "x", { get: getter, set: setter, configurable: true });
const child = Object.create(parent);
jit.prepare(lookupBoth);
for (let i = 0; i < 20; ++i) lookupBoth(child, "x");
jit.compile(lookupBoth);
const [g, s] = lookupBoth(child, "x");
if (g !== getter || s !== setter) throw new Error("wrong accessor");

// CHECK-FUNCTION: lookupBoth
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeLookupGetter
// CHECK: CallIntrinsic ObjectPrototypeLookupSetter
// CHECK-COUNT-0: CallNative

Object.defineProperty(parent, "x", { get: setter, set: getter });
const [g2, s2] = lookupBoth(child, "x");
if (g2 !== setter || s2 !== getter) throw new Error("missed accessor change");
