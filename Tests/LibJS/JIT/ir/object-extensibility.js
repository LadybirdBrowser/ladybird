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

// A proxy requires the Object.isFrozen builtin because it can have traps.
const frozenProxy = new Proxy(Object.freeze([1, 2, 3]), {});
function frozen(object) {
    return Object.isFrozen(object);
}
function frozenProxyIsFrozen() {
    return frozen(frozenProxy);
}
jit.prepare(frozenProxyIsFrozen);
for (let i = 0; i < 10; ++i) frozenProxyIsFrozen();
jit.compile(frozenProxyIsFrozen);
if (frozenProxyIsFrozen() !== true) throw new Error("wrong result for a proxy of a frozen array");
jit.discard(frozenProxyIsFrozen);
jit.compile(frozenProxyIsFrozen);
if (frozenProxyIsFrozen() !== true) throw new Error("wrong result for a proxy of a frozen array");

// CHECK-FUNCTION: frozenProxyIsFrozen
// CHECK-PASS: frame initialization
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic ObjectIsFrozen
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty) -> [[COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK: CallNative {{@e1:[0-9]+}} without inlined frames
// CHECK-COUNT-1: CallNative
// CHECK-COUNT-0: CallSlowPath

// These calls change property attributes, extensibility and the guards for direct element stores.
function changeIntegrity(array, source, target) {
    Object.freeze(array);
    Object.seal(source);
    Object.preventExtensions(target);
    return Object.isFrozen(array) && Object.isSealed(source) && !Object.isExtensible(target);
}
jit.prepare(changeIntegrity);
for (let i = 0; i < 20; ++i) changeIntegrity([i, i + 1], { i }, { a: i });
jit.compile(changeIntegrity);
const array = [1, 2],
    source = { a: 1 },
    target = { b: 2 };
if (
    !changeIntegrity(array, source, target) ||
    Reflect.set(array, 0, 9) ||
    Reflect.deleteProperty(source, "a") ||
    Reflect.set(target, "c", 3)
)
    throw new Error("attributes");

// CHECK-FUNCTION: changeIntegrity
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectFreeze
// CHECK: CallIntrinsic ObjectSeal
// CHECK: CallIntrinsic ObjectPreventExtensions
// CHECK-COUNT-0: CallNative
