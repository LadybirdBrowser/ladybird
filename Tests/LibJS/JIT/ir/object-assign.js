// REQUIRES: inline-allocation
// Object.assign of the realm of the code calls its runtime helper, without a native frame, for any number of sources.

const defaults = { a: 1, b: 2 };
function assignOne(i) {
    return Object.assign({}, defaults).b + i;
}
function assignTarget() {
    return Object.assign({});
}
jit.prepare(assignOne);
jit.prepare(assignTarget);
for (let i = 0; i < 10; ++i) {
    assignOne(i);
    assignTarget();
}
jit.compile(assignOne);
jit.compile(assignTarget);
if (assignOne(1) !== 3 || Object.keys(assignTarget()).length !== 0) throw new Error("wrong result");

// CHECK-FUNCTION: assignOne
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectAssign ({{[^,]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: assignTarget
// CHECK-PASS: frame initialization
// CHECK: [[T:v[0-9]+]] = AllocateObject
// CHECK: CallIntrinsic ObjectAssign ({{[^,]+}}, [[T]])
// CHECK-COUNT-0: CallNative

// Copying adds properties and changes the shape of the new object, so a read after the call loads the property from
// the object instead of knowing that it is missing.
function assignAndRead(source) {
    const target = {};
    Object.assign(target, source);
    return target.m;
}
// A target that the code did not allocate takes the helper as well.
function assignExisting(target) {
    return Object.assign(target, defaults);
}
// The helper takes all sources of a call.
function assignTwo() {
    return Object.assign({}, defaults, defaults);
}
// Calls without a target call the builtin.
function assignNothing() {
    try {
        return Object.assign();
    } catch {
        return null;
    }
}
jit.prepare(assignAndRead);
jit.prepare(assignExisting);
jit.prepare(assignTwo);
jit.prepare(assignNothing);
for (let i = 0; i < 10; ++i) {
    assignAndRead({ m: 2 });
    assignExisting({});
    assignTwo();
    assignNothing();
}
jit.compile(assignAndRead);
jit.compile(assignExisting);
jit.compile(assignTwo);
jit.compile(assignNothing);
if (assignAndRead({ m: 2 }) !== 2 || assignNothing() !== null) throw new Error("wrong result");

// CHECK-FUNCTION: assignAndRead
// CHECK-PASS: dead code elimination
// CHECK: [[Q:v[0-9]+]] = AllocateObject
// CHECK: CallIntrinsic ObjectAssign ({{[^,]+}}, [[Q]],
// CHECK: CheckShape {{.*}} ([[Q]],

// CHECK-FUNCTION: assignExisting
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectAssign
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: assignTwo
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectAssign ({{[^,]+}}, {{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: assignNothing
// CHECK-PASS: frame initialization
// CHECK-NOT: CallIntrinsic ObjectAssign
// CHECK: CallNative
