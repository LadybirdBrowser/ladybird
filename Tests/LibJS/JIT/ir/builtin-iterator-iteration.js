// For-of loops over Maps, Sets, their iterators and array iterators get the iterator the runtime gets without calling
// a method, where the loop got iterators of that kind before, so that a loop over map.keys() or array.entries() makes
// its iterator and steps it without a native frame. The runtime declines (with the empty value) for other values,
// which go on to the case of the next kind the loop got, and to the slow path after the last.

function keys(map) {
    let total = 0;
    for (const key of map.keys()) total += key;
    return total;
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys(new Map([[i, i]]));
jit.compile(keys);

// CHECK-FUNCTION: keys
// CHECK-PASS: graph building
// CHECK: [[KEYS:v[0-9]+]] = CallIntrinsic MapPrototypeKeys
// CHECK: [[ITERATOR:v[0-9]+]] = CallIntrinsic GetMapIterator ([[ITERATOR_OF:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[ITERATOR]], #empty)
// CHECK-NOT: CallIntrinsic GetSetIterator
// CHECK: CallSlowPath GetIterator
// CHECK: CallIntrinsic MapIteratorStep
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative

function entries(array) {
    let total = 0;
    for (const [index, value] of array.entries()) total += index * value;
    return total;
}
jit.prepare(entries);
for (let i = 0; i < 10; ++i) entries([i, i + 1]);
jit.compile(entries);

// CHECK-FUNCTION: entries
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeEntries
// CHECK: CallIntrinsic GetArrayIterator
// CHECK: LoadArrayIteratorArray
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative

// A loop that got Map and Set iterators tries both kinds, Maps first.
function both(collection) {
    let count = 0;
    for (const value of collection) ++count;
    return count;
}
jit.prepare(both);
for (let i = 0; i < 10; ++i) both(i & 1 ? new Map([[i, i]]) : new Set([i]));
jit.compile(both);
both(new Set([1, 2]));
both([1, 2, 3]);

// CHECK-FUNCTION: both
// CHECK-PASS: graph building
// CHECK: [[MAP_ITERATOR:v[0-9]+]] = CallIntrinsic GetMapIterator ([[COLLECTION:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[MAP_ITERATOR]], #empty)
// CHECK: [[SET_ITERATOR:v[0-9]+]] = CallIntrinsic GetSetIterator ([[COLLECTION]])
// CHECK-NEXT: BranchTaggedEquals ([[SET_ITERATOR]], #empty)
// CHECK-NOT: CallIntrinsic GetArrayIterator

// Typed arrays are iterated through new array iterators, which are not the iterable itself, so a loop that only got
// those has no array iterator case, which would only decline.
function sumTyped(typed) {
    let total = 0;
    for (const value of typed) total += value;
    return total;
}
jit.prepare(sumTyped);
for (let i = 0; i < 10; ++i) sumTyped(new Uint8Array([i, 1]));
jit.compile(sumTyped);

// CHECK-FUNCTION: sumTyped
// CHECK-PASS: graph building
// CHECK-NOT: CallIntrinsic GetArrayIterator
// CHECK: CallSlowPath GetIterator
