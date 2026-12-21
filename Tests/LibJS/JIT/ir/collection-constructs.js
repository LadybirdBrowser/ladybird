// new Map(), new Set(), new WeakMap() and new WeakSet() make the empty collection through the runtime's helpers. An
// iterable takes the slow path of the construct.

function makeMap(iterable) {
    return new Map(iterable);
}
jit.prepare(makeMap);
for (let i = 0; i < 10; ++i) makeMap(undefined);
jit.compile(makeMap);

// CHECK-FUNCTION: makeMap
// CHECK-PASS: graph building
// CHECK: BranchNullish
// CHECK: CallIntrinsic NewMap
// CHECK: CallSlowPath CallConstruct

function makeCollections() {
    return [new Set(), new WeakMap(), new WeakSet()];
}
jit.prepare(makeCollections);
for (let i = 0; i < 10; ++i) makeCollections();
jit.compile(makeCollections);

// CHECK-FUNCTION: makeCollections
// CHECK-PASS: graph building
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: CallIntrinsic NewSet
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: CallIntrinsic NewWeakMap
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: CallIntrinsic NewWeakSet
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: Return
