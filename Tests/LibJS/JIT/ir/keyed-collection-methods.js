// The methods of Set, WeakMap and WeakSet that look up, add and remove entries, and Map.prototype.delete, become
// calls of their runtime helpers where the call sites saw only them, like Map.prototype.get and has. The helpers
// decline (with the empty value) for receivers the builtins throw for, so that the slow path calls the builtin.

function toggle(set, key) {
    return set.has(key) ? set.delete(key) : set.add(key) === set;
}
jit.prepare(toggle);
const set = new Set([1]);
for (let i = 0; i < 10; ++i) toggle(set, i & 3);
jit.compile(toggle);

// CHECK-FUNCTION: toggle
// CHECK-PASS: graph building
// CHECK: [[HAS:v[0-9]+]] = CallIntrinsic SetPrototypeHas ([[SET:v[0-9]+]], [[KEY:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], #empty)
// CHECK: [[DELETE:v[0-9]+]] = CallIntrinsic SetPrototypeDelete ([[SET]], [[KEY]])
// CHECK-NEXT: BranchTaggedEquals ([[DELETE]], #empty)
// CHECK: [[ADD:v[0-9]+]] = CallIntrinsic SetPrototypeAdd ([[SET]], [[KEY]])
// CHECK-NEXT: BranchTaggedEquals ([[ADD]], #empty)

function remember(weakMap, weakSet, map, key) {
    if (!weakSet.has(key)) weakSet.add(key);
    weakMap.set(key, weakMap.has(key));
    map.delete(key);
    return weakMap.get(key);
}
jit.prepare(remember);
const keys = [{}, {}, {}];
for (let i = 0; i < 10; ++i) remember(new WeakMap(), new WeakSet(), new Map(), keys[i % 3]);
jit.compile(remember);

// CHECK-FUNCTION: remember
// CHECK-PASS: graph building
// CHECK: CallIntrinsic WeakSetPrototypeHas ([[WEAK_SET:v[0-9]+]], [[KEY:v[0-9]+]])
// CHECK: CallIntrinsic WeakSetPrototypeAdd ([[WEAK_SET]], [[KEY]])
// CHECK: [[HAS:v[0-9]+]] = CallIntrinsic WeakMapPrototypeHas ([[WEAK_MAP:v[0-9]+]], [[KEY]])
// CHECK: CallIntrinsic WeakMapPrototypeSet ([[WEAK_MAP]], [[KEY]], {{v[0-9]+}})
// CHECK: CallIntrinsic MapPrototypeDelete ({{v[0-9]+}}, [[KEY]])
// CHECK: CallIntrinsic WeakMapPrototypeGet ([[WEAK_MAP]], [[KEY]])

console.log(toggle(set, 2), remember(new WeakMap(), new WeakSet(), new Map(), keys[0]));
