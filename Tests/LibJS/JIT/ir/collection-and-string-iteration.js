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

// CHECK-FUNCTION: step
// CHECK-PASS: graph building
// CHECK: [[MAP:v[0-9]+]] = CallIntrinsic MapIteratorPrototypeNext ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[MAP]], #empty)
// CHECK: [[SET:v[0-9]+]] = CallIntrinsic SetIteratorPrototypeNext ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[SET]], #empty)
// CHECK: [[STRING:v[0-9]+]] = CallIntrinsic StringIteratorPrototypeNext ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[STRING]], #empty)
