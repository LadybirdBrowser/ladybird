// Keyed accesses are made of small nodes: a check of the elements kind,
// the element counts, bounds checks against them, the load or store, and
// for holey elements a check for a hole. Sites that speculation does not
// cover branch on the elements kinds and keys their feedback saw, and take
// the slow path for anything else. Reads that have seen missing elements
// on ordinary arrays exit on unexpected receivers until the first exit.

function sum(a) {
    let s = 0;
    for (let i = 0; i <= a.length; i++) {
        const v = a[i];
        if (v !== undefined) s += v;
    }
    return s;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum([1, 2, 3]);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: frame initialization
// CHECK: CheckArray
// CHECK: LoadElementsLength
// CHECK: CheckNonNegativeInt32
// CHECK-NOT: CallSlowPath GetLength
// CHECK: BranchElementsKind Packed
// CHECK: LoadElementsCapacity
// CHECK-NEXT: BranchIndexInBothBounds
// CHECK: LoadElementAt Packed
// CHECK: cold:
// CHECK: Exit SlowPath
// CHECK-NOT: CallSlowPath GetByValue

function get(o, k) {
    return o[k];
}
jit.prepare(get);
const object = { a: 1, b: 2, c: 3 };
for (let i = 0; i < 10; ++i) get(object, "abc"[i % 3]);
jit.compile(get);

// CHECK-FUNCTION: get
// CHECK-PASS: frame initialization
// CHECK-NOT: BranchElementsKind
// CHECK: ProbeKeyedCache cache
// CHECK: cold:
// CHECK-NEXT: CallSlowPath GetByValue

function set(o, k, v) {
    o[k] = v;
}
jit.prepare(set);
for (let i = 0; i < 10; ++i) set(object, "abc"[i % 3], i);
jit.compile(set);

// CHECK-FUNCTION: set
// CHECK-PASS: frame initialization
// CHECK: ProbeKeyedStore cache
// CHECK-NEXT: BranchBool

function character(s, i) {
    return s[i];
}
jit.prepare(character);
for (let i = 0; i < 10; ++i) character("hello", i % 5);
jit.compile(character);

// CHECK-FUNCTION: character
// CHECK-PASS: frame initialization
// CHECK: BranchString
// CHECK: StringAddress
// CHECK: StringLength
// CHECK-NEXT: BranchIndexInBounds
// CHECK: LoadStringCodeUnit
// CHECK-NEXT: BranchInt32GreaterThanEquals
// CHECK: SingleCharacterString
// CHECK: CallIntrinsic StringCodeUnitAt
// CHECK: CallIntrinsic StringFromWideCodeUnit

// Typed arrays of floats load doubles, which become numbers.

function float(a, i) {
    return a[i];
}
jit.prepare(float);
const floats = new Float64Array([0.5, 1.5, 2.5]);
for (let i = 0; i < 10; ++i) float(floats, i % 3);
jit.compile(float);

// CHECK-FUNCTION: float
// CHECK-PASS: frame initialization
// CHECK: CheckElements TypedArray(Float64)
// CHECK-NOT: LoadTypedArrayLength
// CHECK: CheckTypedArrayBounds
// CHECK: LoadElementAt TypedArray(Float64)
// CHECK-NEXT: BoxFloat64

if (float(floats, 2) !== 2.5 || float(floats, -1) !== undefined || float(floats, 3) !== undefined)
    throw new Error("incorrect typed array bounds");

// Stores into typed arrays check that values are numbers and convert them to the kind of the elements.

function storeNumber(a, i, v) {
    a[i] = v;
}
jit.prepare(storeNumber);
const integers = new Int32Array(4);
for (let i = 0; i < 10; ++i) storeNumber(integers, i % 4, i + 0.5);
jit.compile(storeNumber);

// CHECK-FUNCTION: storeNumber
// CHECK-PASS: frame initialization
// CHECK: [[NUMBER:v[0-9]+]]:float64 = CheckNumber
// CHECK-NEXT: [[INTEGER:v[0-9]+]]:int32 = Float64ToInt32 ([[NUMBER]])
// CHECK: CheckElements TypedArray(Int32)
// CHECK-NOT: LoadTypedArrayLength
// CHECK: CheckTypedArrayBounds
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK-SAME: [[INTEGER]]

// A constant index still needs a check against the actual length of each view.

function storeSecond(a) {
    a[1] = 123;
}
jit.prepare(storeSecond);
for (let i = 0; i < 10; ++i) storeSecond(integers);
jit.compile(storeSecond);
const twoElements = new Int32Array(2);
storeSecond(twoElements);
if (twoElements[1] !== 123) throw new Error("did not store to the last element");
twoElements[1] = 42;
storeSecond(twoElements.subarray(0, 1));
if (twoElements[1] !== 42) throw new Error("stored outside the view");

// CHECK-FUNCTION: storeSecond
// CHECK-PASS: frame initialization
// CHECK: CheckTypedArrayBounds (#i32:1,
// CHECK: StoreElementAt TypedArray(Int32)

// Stores that exited for a value that is no number take numbers of their kind once recompiled, and leave other values
// to the slow path.

function store(a, i, v) {
    a[i] = v;
}
jit.prepare(store);
for (let i = 0; i < 10; ++i) store(integers, i % 4, i);
jit.compile(store);
store(integers, 0, "x");
jit.discard(store);
jit.compile(store);

// CHECK-FUNCTION: store
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind TypedArray(Int32)
// CHECK: BranchInt32Value
// CHECK: UnboxInt32
// CHECK: BranchIndexInBounds
// CHECK: StoreElementAt TypedArray(Int32)

// Appending at the length rules out both an in-bounds store and a gap.
// Only the capacity check is needed before appending like push.

function append(a, v) {
    a[a.length] = v;
}
jit.prepare(append);
for (let i = 0; i < 10; ++i) append([1, 2, 3], i);
jit.compile(append);

// CHECK-FUNCTION: append
// CHECK-PASS: frame initialization
// CHECK: CheckArray
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK: CheckNonNegativeInt32
// CHECK: BranchElementsKind Packed
// CHECK-NOT: BranchIndexInBounds
// CHECK-NOT: BranchInt32StrictlyEquals
// CHECK: CheckAppendableArray
// CHECK: LoadElementsCapacity
// CHECK-NEXT: BranchIndexInBounds
// CHECK: AppendElement
// CHECK-COUNT-0: StoreElementAt

const appended = [1];
append(appended, 2);
if (appended.length !== 2 || appended[1] !== 2) throw new Error("expected an append");

// Starting with an empty array and then appending to its packed storage
// needs no generic store, even on the first write.
function write(a, i, v) {
    a[i] = v;
}
jit.prepare(write);
for (let i = 0; i < 10; ++i) {
    const a = [];
    write(a, 0, i);
    write(a, 1, i + 1);
}
jit.compile(write);

// CHECK-FUNCTION: write
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Packed
// CHECK: CheckAppendableArray
// CHECK: CallArrayPush
// CHECK-COUNT-0: CallSlowPath PutByValue

const fresh = [];
write(fresh, 0, 7);
write(fresh, 1, 8);
if (fresh.length !== 2 || fresh[0] !== 7 || fresh[1] !== 8 || jit.exitCount(write)) throw new Error("first append");

// The path that grows the array need not test a constant index for its sign.
function writeThird(a, v) {
    a[2] = v;
}
jit.prepare(writeThird);
for (let i = 0; i < 10; ++i) writeThird([1, 2], i);
jit.compile(writeThird);

// CHECK-FUNCTION: writeThird
// CHECK-PASS: frame initialization
// CHECK: BranchIndexInBounds (#i32:2,
// CHECK: CallArrayPush
// CHECK-COUNT-0: BranchInt32GreaterThanEquals

const pair = [1, 2];
writeThird(pair, 3);
writeThird(pair, 4);
if (pair.length !== 3 || pair[2] !== 4) throw new Error("constant index append");

// Holey elements check for holes.

function holey(a, i) {
    return a[i];
}
jit.prepare(holey);
const holes = [1, , 3];
for (let i = 0; i < 10; ++i) holey(holes, i % 2 ? 0 : 2);
jit.compile(holey);

// CHECK-FUNCTION: holey
// CHECK-PASS: frame initialization
// CHECK: CheckElements Holey
// CHECK: LoadElementChecked
// CHECK-NEXT: CheckNotHole

const longer = new Array(100);
longer[0] = 17;
if (holey(longer, 0) !== 17 || holey(longer, 99) !== undefined) throw new Error("element beyond capacity");

// A read that handles holes can use the same path for all the empty
// slots after the last element, up to the capacity of private storage.
function readMissing(a, i) {
    return a[i];
}
jit.prepare(readMissing);
const sparse = new Array(8);
sparse[1] = 2;
sparse[3] = 4;
for (let i = 0; i < 10; ++i) readMissing(sparse, i);
jit.compile(readMissing);

// CHECK-FUNCTION: readMissing
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Holey
// CHECK-NOT: LoadElementsLength
// CHECK: LoadElementOrEmpty
// CHECK-NEXT: BranchTaggedEquals
// CHECK: BranchNoInheritedElements

if (readMissing(sparse, 3) !== 4 || readMissing(sparse, 2) !== undefined) throw new Error("hole");
sparse.length = 2;
if (readMissing(sparse, 3) !== undefined || readMissing(sparse, 20) !== undefined) throw new Error("truncated array");
const empty = [];
if (readMissing(empty, 0) !== undefined) throw new Error("empty array");
if (readMissing(sparse, 0x7fffffff) !== undefined) throw new Error("large index");
if (jit.exitCount(readMissing)) throw new Error("unexpected exit reading missing elements");
empty[-1] = 123;
if (readMissing(empty, -1) !== 123) throw new Error("negative property key");
Object.setPrototypeOf(sparse, { 3: 42 });
if (readMissing(sparse, 3) !== 42) throw new Error("inherited element after truncation");

// A site that has only seen empty arrays can still read packed elements.
function readFirst(a) {
    return a[0];
}
jit.prepare(readFirst);
for (let i = 0; i < 10; ++i) readFirst([]);
jit.compile(readFirst);

// CHECK-FUNCTION: readFirst
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Packed
// CHECK: BranchNoInheritedElements
// CHECK-COUNT-0: CallSlowPath GetByValue

if (readFirst([]) !== undefined || readFirst(fresh) !== 7 || jit.exitCount(readFirst)) throw new Error("first read");
const inherited = [];
Object.setPrototypeOf(inherited, { 0: 42 });
if (readFirst(inherited) !== 42) throw new Error("inherited first element");

// Truncating shared storage leaves the old keys in the buffer.
function readKey(a, i) {
    return a[i];
}
const keys = Object.keys({ a: 1, b: 2, c: 3 });
jit.prepare(readKey);
for (let i = 0; i < 10; ++i) readKey(i % 2 ? keys : holes, i % 4);
jit.compile(readKey);

// CHECK-FUNCTION: readKey
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind HoleyOrShared
// CHECK: LoadElementsLength
// CHECK: LoadElementsCapacity
// CHECK-NEXT: BranchIndexInBothBounds

keys.length = 1;
if (readKey(keys, 1) !== undefined || readKey(keys, 0) !== "a") throw new Error("truncated shared storage");

// Both accesses share the same kind check and element count. The loop guard
// covers a[i], but a[i + 1] still needs its own bounds check.

function pairs(a, n) {
    let s = 0;
    for (let i = 0; i < n; i++) s = (s + a[i] + a[i + 1]) | 0;
    return s;
}
jit.prepare(pairs);
for (let i = 0; i < 10; ++i) pairs([1, 2, 3, 4], 3);
jit.compile(pairs);

// CHECK-FUNCTION: pairs
// CHECK-PASS: graph building
// CHECK-COUNT-2: CheckElements Packed
// CHECK-PASS: loop invariant code motion
// CHECK: [[OBJECT:v[0-9]+]] = CheckElements Packed
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = CellAddress ([[OBJECT]])
// CHECK-NEXT: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength ([[ADDRESS]])
// CHECK-NEXT: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity ([[ADDRESS]])
// CHECK-NEXT: [[BOUND:v[0-9]+]]:int32 = Uint32Min ([[LENGTH]], [[CAPACITY]])
// CHECK: CheckLoopLimit ({{v[0-9]+}}, [[BOUND]])
// CHECK: loop:
// CHECK: Int32LessThan ([[INDEX:v[0-9]+]],
// CHECK-NOT: CheckBounds
// CHECK: LoadElementAt Packed ([[ADDRESS]], [[INDEX]])
// CHECK-NOT: CheckElements
// CHECK-NOT: LoadElementsLength
// CHECK: [[NEXT:v[0-9]+]]:int32 = CheckBounds ({{v[0-9]+}}, [[BOUND]])
// CHECK-NEXT: LoadElementAt Packed ({{v[0-9]+}}, [[NEXT]])

// With only one use of each bound, the load can check the length and capacity in memory.
function second(a) {
    return a[1];
}
jit.prepare(second);
for (let i = 0; i < 10; ++i) second([1, 2, 3]);
jit.compile(second);

// CHECK-FUNCTION: second
// CHECK-PASS: frame initialization
// CHECK-NOT: LoadElementsLength
// CHECK-NOT: LoadElementsCapacity
// CHECK: LoadElementChecked ({{v[0-9]+}}, #i32:1)

if (second([1, 2]) !== 2 || second([]) !== undefined) throw new Error("constant index");

function fromKeys(array, i) {
    return array[i];
}
const shared = Object.keys({ first: 1, second: 2, third: 3 });
jit.prepare(fromKeys);
for (let i = 0; i < 10; ++i) fromKeys(shared, i % 3);
jit.compile(fromKeys);

// CHECK-FUNCTION: fromKeys
// CHECK-PASS: frame initialization
// CHECK: CheckElements PackedOrShared
// CHECK: LoadElementChecked

shared.length = 1;
if (fromKeys(shared, 0) !== "first") throw new Error("element within length");
if (fromKeys(shared, 1) !== undefined) throw new Error("element beyond length");
if (jit.exitCount(fromKeys) !== 1) throw new Error("missing bounds exit");

// A store still compares its index with each bound separately.
function setSecond(a, value) {
    a[1] = value;
}
jit.prepare(setSecond);
const assigned = [1, 2, 3];
for (let i = 0; i < 10; ++i) setSecond(assigned, i);
jit.compile(setSecond);
setSecond(assigned, 23);
if (assigned[1] !== 23) throw new Error("element store");

// CHECK-FUNCTION: setSecond
// CHECK-PASS: frame initialization
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK-NEXT: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity
// CHECK-NEXT: CheckBothBounds (#i32:1, [[LENGTH]], [[CAPACITY]])
// CHECK-NEXT: StoreElementAt Packed
