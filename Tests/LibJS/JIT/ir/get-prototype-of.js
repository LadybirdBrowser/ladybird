// Object.getPrototypeOf and Reflect.getPrototypeOf look up the prototype through a runtime helper, without a native
// frame, and exit where the helper declines.

class A {}
const objects = [new A(), {}, []];
function count(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        const object = objects[i % 3];
        if (Object.getPrototypeOf(object) === A.prototype) ++total;
        if (Reflect.getPrototypeOf(object) === Array.prototype) total += 2;
    }
    return total;
}
jit.prepare(count);
count(30);
jit.compile(count);
if (count(6) !== 6) throw new Error("wrong prototypes");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic GetPrototypeOf
// CHECK: CallIntrinsic GetPrototypeOf
// CHECK-NOT: CallNative

// A site that got a value the helper declines for exits once, and keeps the helper in the next code, with the call's
// slow path for such values.

function prototypeOf(value) {
    return Object.getPrototypeOf(value);
}
jit.prepare(prototypeOf);
for (let i = 0; i < 10; ++i) prototypeOf(objects[i % 3]);
jit.compile(prototypeOf);
if (prototypeOf("string") !== String.prototype) throw new Error("wrong primitive");
jit.discard(prototypeOf);
jit.compile(prototypeOf);
if (prototypeOf(objects[0]) !== A.prototype) throw new Error("wrong object");

// CHECK-FUNCTION: prototypeOf
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic GetPrototypeOf
// CHECK: CallSlowPath
// CHECK-NOT: Exit SlowPath

// In an inlined callee, that slow path calls the builtin directly, without publishing the frame of the callee.
function prototypeOfInlined(value) {
    return prototypeOf(value);
}
jit.prepare(prototypeOfInlined);
for (let i = 0; i < 10; ++i) prototypeOfInlined(objects[i % 3]);
jit.compile(prototypeOfInlined);
if (prototypeOfInlined("string") !== String.prototype) throw new Error("wrong primitive");
jit.discard(prototypeOfInlined);
jit.compile(prototypeOfInlined);
if (prototypeOfInlined(new Proxy([], {})) !== Array.prototype) throw new Error("wrong proxy");

// CHECK-FUNCTION: prototypeOfInlined
// CHECK-PASS: frame initialization
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic GetPrototypeOf
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty) -> [[COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK: CallNative {{@e1:[0-9]+}} without inlined frames
// CHECK-COUNT-1: CallNative
// CHECK-COUNT-0: CallSlowPath
