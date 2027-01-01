// Different shapes at one site use the helpers. A getter or proxy takes the slow path without an exit.
function valuesAndEntries(object) {
    return [Object.values(object), Object.entries(object)];
}
jit.prepare(valuesAndEntries);
for (let i = 0; i < 10; ++i) valuesAndEntries(i & 1 ? { a: i, b: "x" } : { c: i });
jit.compile(valuesAndEntries);

// CHECK-FUNCTION: valuesAndEntries
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectValues ({{[^,]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic ObjectEntries ({{[^,]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

function show(object) {
    const [values, entries] = valuesAndEntries(object);
    return JSON.stringify(values) + JSON.stringify(entries);
}
const hidden = { a: 1, b: 2, c: 3 };
Object.defineProperty(hidden, "b", { enumerable: false });
const symbolic = { [Symbol("s")]: 0, z: 1 };
let reads = 0;
const getter = {
    x: 1,
    get y() {
        return ++reads;
    },
};
const expected = [
    [{ a: 1, b: "x" }, '[1,"x"][["a",1],["b","x"]]'],
    [hidden, '[1,3][["a",1],["c",3]]'],
    [symbolic, '[1][["z",1]]'],
    [{}, "[][]"],
    [getter, '[1,1][["x",1],["y",2]]'],
    [[5, 6], '[5,6][["0",5],["1",6]]'],
    [{ 1: "one", a: "a" }, '["one","a"][["1","one"],["a","a"]]'],
    [new Proxy({ p: 1 }, {}), '[1][["p",1]]'],
    ["ab", '["a","b"][["0","a"],["1","b"]]'],
    [{ a: 1, b: 2 }, '[1,2][["a",1],["b",2]]'],
];
for (const [object, result] of expected) {
    if (show(object) !== result) throw new Error("wrong values or entries: " + show(object));
}
if (!jit.isCompiled(valuesAndEntries) || jit.discardCount(valuesAndEntries) !== 0) throw new Error("lost the code");
if (jit.exitSites(valuesAndEntries).length !== 0) throw new Error("the site lost its fast path");

// The call can forward an earlier store. A later one cannot change the result.
function storeAndRead(object) {
    object.a = 7;
    const values = Object.values(object);
    object.a = 8;
    return values[0] + object.a;
}
jit.prepare(storeAndRead);
for (let i = 0; i < 10; ++i) storeAndRead({ a: 0 });
jit.compile(storeAndRead);
if (storeAndRead({ a: 0 }) !== 15) throw new Error("wrong order of stores and reads");

// CHECK-FUNCTION: storeAndRead
// CHECK-PASS: dead code elimination
// CHECK: StoreNamed
// CHECK: BranchPlainNamedObject
// CHECK: InitializeElement [0] ({{v[0-9]+}}, #7)
// CHECK: StoreNamed

function values(object) {
    return Object.values(object);
}
function valueCount(object) {
    return Object.values(object).length;
}
const key = Symbol();
for (const fn of [values, valueCount]) {
    jit.prepare(fn);
    for (let i = 0; i < 10; ++i) fn({ a: i, [key]: 0, b: i + 1 });
    jit.compile(fn);
}

// CHECK-FUNCTION: values
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject
// CHECK: LoadNamed +0 (
// CHECK: LoadNamed +2 (
// CHECK: AllocateArray with 2 elements
// CHECK-COUNT-0: CallIntrinsic ObjectValues

// CHECK-FUNCTION: valueCount
// CHECK-PASS: dead code elimination
// CHECK: CheckShape
// CHECK: BranchPlainNamedObject
// CHECK-COUNT-0: LoadNamed +0 (
// CHECK-COUNT-0: LoadNamed +2 (
// CHECK-COUNT-0: AllocateArray
// CHECK-COUNT-0: CallIntrinsic ObjectValuesLength

function entries(object) {
    return Object.entries(object);
}
jit.prepare(entries);
for (let i = 0; i < 10; ++i) entries({ a: i, [key]: 0, b: i + 1 });
jit.compile(entries);

// CHECK-FUNCTION: entries
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject
// CHECK: LoadNamed +0 (
// CHECK: LoadNamed +2 (
// CHECK: AllocateArray with 2 elements
// CHECK: AllocateArray with 2 elements
// CHECK: AllocateArray with 2 elements
// CHECK-COUNT-0: CallIntrinsic ObjectEntries

function countWithReadOnlySlot(object) {
    return Object.entries(object).length;
}
const source = { a: 1, b: 2, c: 3 };
Object.defineProperty(source, "b", { writable: false });
jit.prepare(countWithReadOnlySlot);
for (let i = 0; i < 10; ++i) countWithReadOnlySlot(source);
jit.compile(countWithReadOnlySlot);

// CHECK-FUNCTION: countWithReadOnlySlot
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject
// CHECK-COUNT-0: LoadNamed +0 (
// CHECK: LoadNamed +1 (
// CHECK-COUNT-0: LoadNamed +2 (
// CHECK-COUNT-0: AllocateArray
