// For-of loops step iterators whose next method is the builtin one of Map, Set
// or String iterators of the realm through the runtime, without calling the
// method, in a case for each kind of iterator the loop saw. The runtime
// declines (with the empty value) at the end of the iteration, and the slow
// path finishes it then, as it takes the steps of other next methods. Explicit
// calls of these next methods become calls of their runtime helpers.

function sum(set) {
    let total = 0;
    for (const value of set) total += value;
    return total;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(new Set([1, 2, i]));
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: graph building
// CHECK: CallSlowPath GetIterator
// CHECK-NOT: LoadArrayIteratorArray
// CHECK-NOT: CallIntrinsic MapIteratorStep
// CHECK: [[SET:v[0-9]+]] = CallIntrinsic SetIteratorStep ([[ITERATOR:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[SET]], #empty)
// CHECK-NOT: CallIntrinsic StringIteratorStep
// CHECK: CallSlowPath IteratorNextUnpack @{{[0-9]+}} ([[ITERATOR]],

function count(iterable) {
    let total = 0;
    for (const value of iterable) total += value.length;
    return total;
}
jit.prepare(count);
for (let i = 0; i < 10; ++i) count(i % 2 ? new Map([["a", 1]]).keys() : "ab");
jit.compile(count);

// CHECK-FUNCTION: count
// CHECK-PASS: graph building
// CHECK: CallSlowPath GetIterator
// CHECK-NOT: LoadArrayIteratorArray
// CHECK: [[MAP:v[0-9]+]] = CallIntrinsic MapIteratorStep ([[ITERATOR:v[0-9]+]])
// CHECK-NEXT: BranchTaggedEquals ([[MAP]], #empty)
// CHECK-NOT: CallIntrinsic SetIteratorStep
// CHECK: [[STRING:v[0-9]+]] = CallIntrinsic StringIteratorStep ([[ITERATOR]])
// CHECK-NEXT: BranchTaggedEquals ([[STRING]], #empty)
// CHECK: CallSlowPath IteratorNextUnpack @{{[0-9]+}} ([[ITERATOR]],

function step(mapIterator, setIterator, stringIterator) {
    return [mapIterator.next(), setIterator.next(), stringIterator.next()];
}
jit.prepare(step);
for (let i = 0; i < 10; ++i) step(new Map([[i, i]]).keys(), new Set([i]).values(), "ab"[Symbol.iterator]());
jit.compile(step);
const results = step(new Map([[3, 5]]).keys(), new Set([7]).values(), "ab"[Symbol.iterator]());
if (results.some(result => result.done) || results.map(result => result.value).join() !== "3,7,a")
    throw new Error("wrong step");
const end = step(new Map().keys(), new Set().values(), ""[Symbol.iterator]());
if (!end.every(result => result.done && result.value === undefined)) throw new Error("wrong end");

// CHECK-FUNCTION: step
// CHECK-PASS: graph building
// CHECK: [[MAP:v[0-9]+]] = CallIntrinsic MapIteratorStep ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[MAP]], #empty)
// CHECK: [[SET:v[0-9]+]] = CallIntrinsic SetIteratorStep ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[SET]], #empty)
// CHECK: [[STRING:v[0-9]+]] = CallIntrinsic StringIteratorStep ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[STRING]], #empty)

// Only the value escapes. The step must still call getters on array-like
// receivers and read length before updating the index.
function nextValue(iterator) {
    return iterator.next().value;
}
jit.prepare(nextValue);
for (let i = 0; i < 10; ++i) nextValue([i].values());
jit.compile(nextValue);
if (nextValue(new Int32Array([3]).values()) !== 3) throw new Error("wrong typed element");
let reads = 0;
const iterator = Array.prototype.values.call({
    get length() {
        if (++reads === 1 && iterator.next().value !== 42) throw new Error("wrong inner value");
        return 2;
    },
    0: 42,
    1: 43,
});
if (nextValue(iterator) !== 42 || nextValue(iterator) !== 43 || reads !== 3) throw new Error("wrong outer value");
if (nextValue(iterator) !== undefined) throw new Error("wrong end value");

// CHECK-FUNCTION: nextValue
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayIteratorStep
// CHECK-COUNT-0: AllocateObject

// A next method installed as a getter still returns an iterator result.
function readStep(iterator) {
    return iterator.step;
}
const map = new Map([["k", 1]]);
const keys = map.keys();
Object.defineProperty(Object.getPrototypeOf(keys), "step", { get: keys.next });
jit.prepare(readStep);
for (let i = 0; i < 10; ++i) readStep(map.keys());
jit.compile(readStep);
const first = readStep(keys);
const last = readStep(keys);
if (first.value !== "k" || first.done !== false || last.value !== undefined || last.done !== true)
    throw new Error("wrong result from next as a getter");

// CHECK-FUNCTION: readStep
// CHECK-PASS: graph building
// CHECK: CallNativeAccessor
