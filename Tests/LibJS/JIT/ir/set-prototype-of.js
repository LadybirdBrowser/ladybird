// The builtin and the inherited setter update prototypes without calling a native function.
function setBoth(a, b, proto) {
    Object.setPrototypeOf(a, proto);
    b.__proto__ = proto;
    return Object.getPrototypeOf(a) === proto && Object.getPrototypeOf(b) === proto;
}
const proto = {};
jit.prepare(setBoth);
for (let i = 0; i < 20; ++i) setBoth({}, {}, i & 1 ? proto : null);
jit.compile(setBoth);
if (!setBoth({}, {}, proto) || !setBoth({}, {}, null)) throw new Error("kept the old prototype");
if (jit.exitCount(setBoth)) throw new Error("exited for an ordinary change");

// CHECK-FUNCTION: setBoth
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectSetPrototypeOf
// CHECK: CallIntrinsic ObjectPrototypeProtoSetter
// CHECK-COUNT-0: CallNative
