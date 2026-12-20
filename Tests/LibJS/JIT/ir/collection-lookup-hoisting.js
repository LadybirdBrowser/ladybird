// Lookups in keyed collections through runtime helpers make no cells and write
// nothing, so a lookup with loop invariant operands leaves a loop that writes
// no collection.

function countHits(map, key, n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (map.has(key)) count += i & 1;
    return count;
}
jit.prepare(countHits);
const map = new Map([[1, "one"]]);
for (let i = 0; i < 10; ++i) countHits(map, 1, 4);
jit.compile(countHits);
if (countHits(map, 1, 4) !== 2) throw new Error("wrong count");

// CHECK-FUNCTION: countHits
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic MapPrototypeHas
// CHECK: loop:
// CHECK-NOT: CallIntrinsic MapPrototypeHas
// CHECK: Return

function countMembers(set, weakSet, weakMap, key, n) {
    let count = 0;
    for (let i = 0; i < n; ++i) {
        if (set.has(key) && weakSet.has(key)) count += weakMap.get(key);
    }
    return count;
}
jit.prepare(countMembers);
const key = {};
const set = new Set([key]);
const weakSet = new WeakSet([key]);
const weakMap = new WeakMap([[key, 1]]);
for (let i = 0; i < 10; ++i) countMembers(set, weakSet, weakMap, key, 4);
jit.compile(countMembers);
if (countMembers(set, weakSet, weakMap, key, 4) !== 4) throw new Error("wrong member count");

// CHECK-FUNCTION: countMembers
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic SetPrototypeHas
// CHECK: CallIntrinsic WeakSetPrototypeHas
// CHECK: CallIntrinsic WeakMapPrototypeGet
// CHECK: loop:
// CHECK-NOT: CallIntrinsic
// CHECK: Return

function sumBelowSize(map) {
    let sum = 0;
    for (let i = 0; i < map.size; ++i) sum += i;
    return sum;
}
jit.prepare(sumBelowSize);
for (let i = 0; i < 10; ++i) sumBelowSize(map);
jit.compile(sumBelowSize);
if (sumBelowSize(new Map().set(1, 1).set(2, 2).set(3, 3)) !== 3) throw new Error("wrong sum");

// CHECK-FUNCTION: sumBelowSize
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic MapPrototypeSize
// CHECK: loop:
// CHECK-NOT: CallIntrinsic
// CHECK: Return
