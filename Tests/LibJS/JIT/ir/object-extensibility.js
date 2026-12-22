// Object.isExtensible and Reflect.isExtensible of ordinary objects read whether the object is extensible inline.
// Object.isFrozen and Object.isSealed of ordinary objects call runtime helpers that read the object and its shape,
// without native frames.

const objects = [{ a: 1 }, Object.freeze({ b: 2 }), [1, 2], Object.seal({ c: 3 })];
function count(n) {
    let total = 0;
    for (let i = 0; i < n; ++i) {
        const object = objects[i & 3];
        if (Object.isExtensible(object)) total += 1;
        if (Reflect.isExtensible(object)) total += 2;
        if (Object.isFrozen(object)) total += 4;
        if (Object.isSealed(object)) total += 8;
    }
    return total;
}
jit.prepare(count);
count(40);
jit.compile(count);
if (count(4) !== 26) throw new Error("wrong answers");

// CHECK-FUNCTION: count
// CHECK-PASS: frame initialization
// CHECK: BranchOrdinaryIsExtensible
// CHECK: BranchExtensible
// CHECK: BranchOrdinaryIsExtensible
// CHECK: BranchExtensible
// CHECK: CallIntrinsic ObjectIsFrozen
// CHECK: CallIntrinsic ObjectIsSealed
// CHECK-COUNT-0: CallNative
// CHECK-COUNT-0: CallSlowPath

// A proxy exits from the test of the method inline, and once it has, the cold side of that test calls the builtin
// directly: in an inlined callee, without publishing the callee's frame.
const proxy = new Proxy({}, {});
function extensible(object) {
    return Object.isExtensible(object);
}
function extensibleProxy() {
    return extensible(proxy);
}
jit.prepare(extensibleProxy);
for (let i = 0; i < 10; ++i) extensibleProxy();
jit.compile(extensibleProxy);
if (extensibleProxy() !== true) throw new Error("a proxy of an extensible object is not extensible");
jit.discard(extensibleProxy);
jit.compile(extensibleProxy);
if (extensibleProxy() !== true) throw new Error("a proxy of an extensible object is not extensible");

// CHECK-FUNCTION: extensibleProxy
// CHECK-PASS: frame initialization
// CHECK: BranchOrdinaryIsExtensible ({{.*}}) -> [[HOT:b[0-9]+]], [[COLD:b[0-9]+]]
// CHECK: [[HOT]] <- {{b[0-9]+}}:
// CHECK-NEXT: BranchExtensible
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK: CallNative {{@e1:[0-9]+}} without inlined frames
// CHECK-COUNT-1: CallNative
// CHECK-COUNT-0: CallSlowPath

// A frozen array has elements, which the helper of Object.isFrozen declines for, and then the builtin is called
// directly.
const frozenArray = Object.freeze([1, 2, 3]);
function frozen(object) {
    return Object.isFrozen(object);
}
function frozenArrayIsFrozen() {
    return frozen(frozenArray);
}
jit.prepare(frozenArrayIsFrozen);
for (let i = 0; i < 10; ++i) frozenArrayIsFrozen();
jit.compile(frozenArrayIsFrozen);
if (frozenArrayIsFrozen() !== true) throw new Error("a frozen array is not frozen");
jit.discard(frozenArrayIsFrozen);
jit.compile(frozenArrayIsFrozen);
if (frozenArrayIsFrozen() !== true) throw new Error("a frozen array is not frozen");

// CHECK-FUNCTION: frozenArrayIsFrozen
// CHECK-PASS: frame initialization
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic ObjectIsFrozen
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty) -> [[COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK: CallNative {{@e1:[0-9]+}} without inlined frames
// CHECK-COUNT-1: CallNative
// CHECK-COUNT-0: CallSlowPath
