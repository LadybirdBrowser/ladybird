// Object.create of the realm of the code calls its runtime helper, without a native frame, with or without an
// undefined second argument.

const prototype = { x: 1 };
function create(i) {
    return Object.create(i & 1 ? prototype : null);
}
function createWithUndefined(i) {
    return Object.create(i & 1 ? prototype : null, undefined);
}
jit.prepare(create);
jit.prepare(createWithUndefined);
for (let i = 0; i < 10; ++i) {
    create(i);
    createWithUndefined(i);
}
jit.compile(create);
jit.compile(createWithUndefined);
if (Object.getPrototypeOf(create(1)) !== prototype || Object.getPrototypeOf(create(2)) !== null)
    throw new Error("wrong prototype");
if (Object.getPrototypeOf(createWithUndefined(1)) !== prototype) throw new Error("wrong prototype");

// CHECK-FUNCTION: create
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectCreate ({{[^,]+}}, {{v[0-9]+}}, #empty)
// CHECK-NOT: CallNative

// CHECK-FUNCTION: createWithUndefined
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectCreate
// CHECK-NOT: CallNative

// Making an object may change the shape of its prototype. Check that the
// stable shape dependency still holds. The helper does not change the
// value of m, so the first load also supplies the second read.
const q = { m: 1 };
function createAndRead() {
    const before = q.m;
    Object.create(q);
    return before + q.m;
}
// Calls with more arguments than the helper takes, or without a prototype, call the builtin.
function createWithExtraArgument() {
    return Object.create(prototype, undefined, 3);
}
function createWithoutPrototype() {
    try {
        return Object.create();
    } catch {
        return null;
    }
}
jit.prepare(createAndRead);
jit.prepare(createWithExtraArgument);
jit.prepare(createWithoutPrototype);
for (let i = 0; i < 10; ++i) {
    createAndRead();
    createWithExtraArgument();
    createWithoutPrototype();
}
jit.compile(createAndRead);
jit.compile(createWithExtraArgument);
jit.compile(createWithoutPrototype);
if (createAndRead() !== 2 || createWithoutPrototype() !== null) throw new Error("wrong result");

// CHECK-FUNCTION: createAndRead
// CHECK-PASS: dead code elimination
// CHECK-NOT: CheckShape
// CHECK: LoadNamed +0 ([[Q:#0x[0-9a-f]+]],
// CHECK: CallIntrinsic ObjectCreate ({{[^,]+}}, [[Q]], #empty)
// CHECK: AssumeValid
// CHECK-NOT: LoadNamed +0 ([[Q]],
// CHECK: Return

// CHECK-FUNCTION: createWithExtraArgument
// CHECK-PASS: frame initialization
// CHECK-NOT: CallIntrinsic ObjectCreate
// CHECK: CallNative

// CHECK-FUNCTION: createWithoutPrototype
// CHECK-PASS: frame initialization
// CHECK-NOT: CallIntrinsic ObjectCreate
// CHECK: CallNative

// A constant null prototype needs no transition.
function withNullPrototype() {
    return Object.create(null);
}
function withUndefinedProperties() {
    return Object.create(null, undefined);
}
jit.prepare(withNullPrototype);
jit.prepare(withUndefinedProperties);
for (let i = 0; i < 10; ++i) {
    withNullPrototype();
    withUndefinedProperties();
}
jit.compile(withNullPrototype);
jit.compile(withUndefinedProperties);
const first = withNullPrototype();
first.extra = 1;
if (first === withNullPrototype() || Object.getPrototypeOf(first) !== null || "extra" in withNullPrototype())
    throw new Error("expected a fresh object with a null prototype");
if (Object.getPrototypeOf(withUndefinedProperties()) !== null) throw new Error("wrong prototype");

// CHECK-FUNCTION: withNullPrototype
// CHECK-PASS: frame initialization
// CHECK: AllocateObject
// CHECK-NOT: CallIntrinsic ObjectCreate

// CHECK-FUNCTION: withUndefinedProperties
// CHECK-PASS: frame initialization
// CHECK: AllocateObject
// CHECK-NOT: CallIntrinsic ObjectCreate
