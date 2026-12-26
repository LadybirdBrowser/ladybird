// Map.prototype.has and Map.prototype.get, where the call sites saw only them, become the same lookup of their runtime
// helper, which gives the empty value where there is no entry, so that code that calls both looks the key up once. The
// code exits where the helper declines, for receivers that are no Map.

function lookup(map, key) {
    return map.has(key) ? map.get(key) : 0;
}
jit.prepare(lookup);
const map = new Map([
    [1, 10],
    [2, 20],
    [3, undefined],
]);
for (let i = 0; i < 10; ++i) lookup(map, i & 3);
jit.compile(lookup);

// CHECK-FUNCTION: lookup
// CHECK-PASS: graph building
// CHECK: [[HAS:v[0-9]+]] = CallIntrinsic MapLookup ([[MAP:v[0-9]+]], [[KEY:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[HAS]], {{.*}})
// CHECK: TaggedNotEquals ({{v[0-9]+}}, #empty)
// CHECK: [[GET:v[0-9]+]] = CallIntrinsic MapLookup ([[MAP]], [[KEY]])
// CHECK: EmptyToUndefined
// CHECK-PASS: check elimination
// CHECK-COUNT-1: CallIntrinsic MapLookup

if (lookup(map, 2) !== 20 || lookup(map, 3) !== undefined || lookup(map, 4) !== 0) throw new Error("wrong lookup");

// A write to a collection between the two makes the second one look again.

function replace(map, key, value) {
    const had = map.has(key);
    map.set(key, value);
    return had ? map.get(key) : -1;
}
jit.prepare(replace);
for (let i = 0; i < 10; ++i) replace(map, i & 7, i);
jit.compile(replace);
if (replace(map, 2, 5) !== 5 || replace(map, 9, 1) !== -1) throw new Error("wrong value after a write");

// CHECK-FUNCTION: replace
// CHECK-PASS: check elimination
// CHECK: CallIntrinsic MapLookup
// CHECK: CallIntrinsic MapPrototypeSet
// CHECK: CallIntrinsic MapLookup

function lookupWeak(map, key) {
    return map.has(key) ? map.get(key) : 0;
}
jit.prepare(lookupWeak);
const key = {};
const weakMap = new WeakMap([[key, undefined]]);
for (let i = 0; i < 10; ++i) lookupWeak(weakMap, i & 1 ? key : {});
jit.compile(lookupWeak);
if (lookupWeak(weakMap, key) !== undefined || lookupWeak(weakMap, {}) !== 0 || lookupWeak(weakMap, 1) !== 0)
    throw new Error("wrong weak lookup");

// CHECK-FUNCTION: lookupWeak
// CHECK-PASS: check elimination
// CHECK-COUNT-1: CallIntrinsic WeakMapLookup

let error;
try {
    lookup({ has: Map.prototype.has, get: Map.prototype.get }, 1);
} catch (e) {
    error = e;
}
console.log(lookup(map, 1), error instanceof TypeError);
