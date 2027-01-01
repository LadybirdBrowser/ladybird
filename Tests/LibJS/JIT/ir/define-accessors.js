// Accessor definitions preserve the other function even when first adding a new property.
function defineBoth(o, get, set) {
    o.__defineGetter__("x", get);
    o.__defineSetter__("x", set);
    return o;
}
function get() {}
function set() {}
jit.prepare(defineBoth);
for (let i = 0; i < 20; ++i) defineBoth({}, get, set);
jit.compile(defineBoth);
const desc = Object.getOwnPropertyDescriptor(defineBoth({}, get, set), "x");
if (desc.get !== get || desc.set !== set) throw new Error("wrong accessor");

// CHECK-FUNCTION: defineBoth
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectPrototypeDefineGetter
// CHECK: CallIntrinsic ObjectPrototypeDefineSetter
// CHECK-COUNT-0: CallNative
