function valueCount(object) {
    return Object.values(object).length;
}

function entryCount(object) {
    return Object.entries(object).length;
}

function propertyNameCount(object) {
    return Object.getOwnPropertyNames(object).length;
}

function symbolCount(object) {
    return Object.getOwnPropertySymbols(object).length;
}

function ownKeyCount(object) {
    return Reflect.ownKeys(object).length;
}

function escapingEntries(object) {
    const entries = Object.entries(object);
    return entries.length ? entries : null;
}

const symbol = Symbol();
const array = [1, , 3];
array.x = 2;
array[symbol] = 4;
Object.defineProperty(array, "hidden", { value: 12 });
const functions = [valueCount, entryCount, propertyNameCount, symbolCount, ownKeyCount];
for (const fn of [...functions, escapingEntries]) {
    jit.prepare(fn);
    for (let i = 0; i < 10; ++i) fn(array);
    jit.compile(fn);
}

function checkCounts(object, expected) {
    for (let i = 0; i < expected.length; ++i) {
        const actual = functions[i](object);
        if (actual !== expected[i]) throw new Error(`${functions[i].name} expected ${expected[i]}, got ${actual}`);
    }
}

checkCounts(array, [3, 3, 5, 1, 6]);
delete array[2];
delete array[symbol];
checkCounts(array, [2, 2, 4, 0, 4]);
checkCounts({ a: 1, [symbol]: 1 }, [1, 1, 1, 1, 2]);
checkCounts("😀", [2, 2, 3, 0]);
checkCounts(true, [0, 0, 0, 0]);
const buffer = new ArrayBuffer(16, { maxByteLength: 32 });
const view = new Float32Array(buffer, 4);
checkCounts(view, [3, 3, 3, 0, 3]);
buffer.resize(4);
view.x = 2;
checkCounts(view, [1, 1, 1, 0, 1]);
if (escapingEntries(array)[1][0] !== "x") throw new Error("escaping array lost");
for (const fn of functions) {
    if (jit.exitSites(fn).length) throw new Error(`exit from ${fn.name}`);
}

let reads = 0;
const getter = {
    get x() {
        ++reads;
        delete this.y;
    },
    y: 1,
};
checkCounts(getter, [1, 1, 1, 0, 1]);
if (reads !== 2) throw new Error("getter count");
try {
    ownKeyCount("a");
    throw new Error("missing TypeError");
} catch (error) {
    if (!(error instanceof TypeError)) throw error;
}

// CHECK-FUNCTION: valueCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectValuesLength
// CHECK: CheckNonNegativeInt32

// CHECK-FUNCTION: entryCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectValuesLength
// CHECK: CheckNonNegativeInt32

// CHECK-FUNCTION: propertyNameCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectGetOwnPropertyNamesLength

// CHECK-FUNCTION: symbolCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectGetOwnPropertySymbolsLength

// CHECK-FUNCTION: ownKeyCount
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ReflectOwnKeysLength

// CHECK-FUNCTION: escapingEntries
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectEntries (

// Different shapes may still all have only default string properties.
// A dictionary's count can then be read directly, but can change in place.
function changingCount(object) {
    return Object.keys(object).length;
}
function noSymbols(object) {
    return Object.getOwnPropertySymbols(object).length;
}
const large = {};
for (let i = 0; i < 160; ++i) large["name" + i] = i;
for (const fn of [changingCount, noSymbols]) {
    jit.prepare(fn);
    for (let i = 0; i < 10; ++i) fn(i & 1 ? large : { a: 1 });
    jit.compile(fn);
}

if (changingCount(large) !== 160) throw new Error("wrong initial count");
large.extra = 1;
if (changingCount(large) !== 161) throw new Error("wrong new count");
if (noSymbols(large) !== 0) throw new Error("unexpected symbol");
if (jit.exitCount(changingCount) || jit.exitCount(noSymbols)) throw new Error("unexpected exit");
large[symbol] = 2;
if (noSymbols(large) !== 1) throw new Error("missing symbol");
if (changingCount(large) !== 161) throw new Error("did not filter a symbol");

// CHECK-FUNCTION: changingCount
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject
// CHECK: LoadDefaultPropertyCount
// CHECK-COUNT-0: CallIntrinsic ObjectKeysLength

// CHECK-FUNCTION: noSymbols
// CHECK-PASS: dead code elimination
// CHECK: LoadDefaultPropertyCount
// CHECK-COUNT-0: CallIntrinsic ObjectGetOwnPropertySymbolsLength
