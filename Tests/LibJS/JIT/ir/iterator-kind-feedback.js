// GetIterator records the kinds of the iterators it gets for the IteratorStep
// and IteratorNextUnpack instructions that step them, and compiled code only
// has the cases of the kinds a step saw: a loop over a generator or an iterator
// with its own next method skips the case of array iterators, and goes right to
// the slow path.

function* numbers(n) {
    for (let i = 0; i < n; ++i) yield i;
}

function sumGenerated(n) {
    let total = 0;
    for (const value of numbers(n)) total += value;
    return total;
}
jit.prepare(sumGenerated);
for (let i = 0; i < 10; ++i) sumGenerated(4);
jit.compile(sumGenerated);
if (sumGenerated(4) !== 6) throw new Error("wrong generated sum");

// CHECK-FUNCTION: sumGenerated
// CHECK-PASS: graph building
// CHECK: CallSlowPath GetIterator
// CHECK-NOT: LoadArrayIteratorArray
// CHECK-NOT: CallIntrinsic
// CHECK: CallSlowPath IteratorNextUnpack

const range = {
    [Symbol.iterator]() {
        let i = 0;
        return { next: () => (i < 4 ? { value: i++, done: false } : { value: undefined, done: true }) };
    },
};

function sumRange(iterable) {
    let total = 0;
    for (const value of iterable) total += value;
    return total;
}
jit.prepare(sumRange);
for (let i = 0; i < 10; ++i) sumRange(range);
jit.compile(sumRange);
if (sumRange(range) !== 6) throw new Error("wrong range sum");

// CHECK-FUNCTION: sumRange
// CHECK-PASS: graph building
// CHECK: CallSlowPath GetIterator
// CHECK-NOT: LoadArrayIteratorArray
// CHECK-NOT: CallIntrinsic
// CHECK: CallSlowPath IteratorNextUnpack

function sumValues(array) {
    let total = 0;
    for (const value of array.values()) total += value;
    return total;
}
jit.prepare(sumValues);
for (let i = 0; i < 10; ++i) sumValues([1, 2, 3]);
jit.compile(sumValues);
if (sumValues([1, 2, 3]) !== 6) throw new Error("wrong array sum");

// CHECK-FUNCTION: sumValues
// CHECK-PASS: graph building
// CHECK: LoadArrayIteratorArray
// CHECK-NOT: CallIntrinsic
// CHECK: CallSlowPath IteratorNextUnpack
