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

// A direct loop over both typed and ordinary arrays keeps its index in a
// register and reads both observed kinds of elements in compiled code.
function sumTyped(typed) {
    let total = 0;
    for (const value of typed) total += value;
    return total;
}
jit.prepare(sumTyped);
for (let i = 0; i < 10; ++i) sumTyped(i & 1 ? new Uint8Array([i, 1]) : [i]);
jit.compile(sumTyped);
if (sumTyped(new Uint8Array([9, 3, 5]).subarray(1)) !== 8) throw new Error("wrong subarray");
if (sumTyped(new Uint8Array()) !== 0) throw new Error("wrong empty view");
if (sumTyped(new Float64Array([1.5, 3])) !== 4.5) throw new Error("wrong typed array fallback");
if (sumTyped([3, 4]) !== 7) throw new Error("wrong ordinary array");

// CHECK-FUNCTION: sumTyped
// CHECK-PASS: graph building
// CHECK-NOT: CallIntrinsic GetArrayIterator
// CHECK: CallSlowPath GetIterator
// CHECK: LoadTypedArrayLength
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK: LoadElementAt Holey
// CHECK-NOT: StoreArrayIteratorIndex

// A loop over a Set that grows while it is iterated gets its iterator and steps it through the runtime. The code
// depends on the realm watching the iteration methods of Sets, so a change of one discards it. This comes last, as
// the change stops the realm from watching them for good.
function grow(set) {
    const seen = [];
    for (const value of set) {
        if (seen.length < 3) set.add(value + "!");
        seen.push(value);
    }
    return seen.length;
}
jit.prepare(grow);
for (let i = 0; i < 10; ++i) grow(new Set(["g" + i]));
jit.compile(grow);
if (grow(new Set(["h"])) !== 4) throw new Error("wrong growth");
const builtinSetIterator = Set.prototype[Symbol.iterator];
Set.prototype[Symbol.iterator] = builtinSetIterator;
if (jit.discardCount(grow) !== 1) throw new Error("the code was not discarded");
if (grow(new Set(["h"])) !== 4) throw new Error("wrong growth after the change");

// CHECK-FUNCTION: grow
// CHECK-PASS: graph building
// CHECK: CallIntrinsic GetSetIterator
// CHECK: CallIntrinsic SetIteratorStep
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
