// Function.prototype.call shifts the receiver and arguments for the same builtin tests as direct calls.
const proto = {};
const object = Object.create(proto);
const { valueOf, isPrototypeOf, hasOwnProperty } = Object.prototype;
function identity(receiver) {
    return valueOf.call(receiver, 42);
}
jit.prepare(identity);
for (let i = 0; i < 10; ++i) identity(object);
jit.compile(identity);
if (identity(object) !== object || identity(7).valueOf() !== 7) throw new Error("wrong receiver");

// CHECK-FUNCTION: identity
// CHECK-PASS: graph building
// CHECK: BranchObject
// CHECK: ToObject
// CHECK-COUNT-0: CallNative

function inherits(receiver, value) {
    return isPrototypeOf.call(receiver, value);
}
jit.prepare(inherits);
for (let i = 0; i < 10; ++i) inherits(proto, object);
jit.compile(inherits);
if (!inherits(proto, object) || inherits(object, proto) || inherits(null, 0)) throw new Error("wrong prototype");

// CHECK-FUNCTION: inherits
// CHECK-PASS: graph building
// CHECK: HasInPrototypeChain
// CHECK-COUNT-0: CallNative

function own(receiver, key) {
    return hasOwnProperty.call(receiver, key, 123);
}
jit.prepare(own);
for (let i = 0; i < 10; ++i) own(object, "x");
jit.compile(own);
if (own(object, "x") || !own({ x: 1 }, "x")) throw new Error("wrong own key");

// CHECK-FUNCTION: own
// CHECK-PASS: graph building
// CHECK: ProbeHasOwnProperty
// CHECK-COUNT-0: CallNative
