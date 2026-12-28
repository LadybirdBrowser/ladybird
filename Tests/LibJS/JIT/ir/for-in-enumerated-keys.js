// A for-in loop's keyed loads and hasOwnProperty() calls of its key get the
// loop's property iterator cache and the key's index as inputs, so code
// generation can find the property at the offset the cache has for the key.

function count(o) {
    let n = 0;
    for (const k in o) if (o.hasOwnProperty(k) && o[k] != null) n++;
    return n;
}
jit.prepare(count);
for (let i = 0; i < 10; ++i) count({ a: 1, b: null, c: i });
jit.compile(count);

// CHECK-FUNCTION: count
// CHECK-PASS: enumerated keys
// CHECK: [[CACHED:v[0-9]+]] = OpenPropertyIteration
// CHECK: [[HIT:v[0-9]+]] = RefineNotTaggedEquals ([[CACHED]], #empty)
// CHECK: [[MISS:v[0-9]+]] = CallSlowPath GetObjectPropertyIterator
// CHECK: [[KEYS:v[0-9]+]] = Phi ([[HIT]], [[MISS]])
// CHECK: [[CACHE:v[0-9]+]]:pointer = CellAddress ([[KEYS]])
// CHECK: [[KEY:v[0-9]+]] = LoadPropertyIteratorKey ([[CACHE]], [[INDEX:v[0-9]+]])
// CHECK: ProbeHasOwnProperty ({{v[0-9]+}}, [[KEY]], [[CACHE]], [[INDEX]])
// CHECK: ProbeKeyedCache cache {{[0-9]+}} ({{v[0-9]+}}, [[KEY]], [[CACHE]], [[INDEX]])

// The key and cursor are live in the caller when a check in the inlined
// call exits. The loop can still use the key from the cache directly.
function increment(value) {
    return value + 1;
}
function compare(left, right) {
    let count = 0;
    for (const key in left) {
        if (key in right && increment(left[key]) === right[key]) ++count;
    }
    return count;
}
jit.prepare(increment);
jit.prepare(compare);
for (let i = 0; i < 10; ++i) compare({ a: i, b: i }, { a: i + 1, b: i });
jit.compile(compare);

// CHECK-FUNCTION: compare
// CHECK-PASS: enumerated keys
// CHECK: [[NAME:v[0-9]+]] = LoadPropertyIteratorKey ([[LIST:v[0-9]+]], [[CURSOR:v[0-9]+]])
// CHECK: ProbeHasProperty ({{v[0-9]+}}, [[NAME]], [[LIST]], [[CURSOR]])
// CHECK: ProbeKeyedCache cache {{[0-9]+}} ({{v[0-9]+}}, [[NAME]], [[LIST]], [[CURSOR]])
// CHECK: Int32Add
// CHECK: ProbeKeyedCache cache {{[0-9]+}} ({{v[0-9]+}}, [[NAME]], [[LIST]], [[CURSOR]])

if (compare({ a: 2, b: "x", c: 4 }, { a: 3, b: "x1", c: 5 }) !== 3) throw new Error("Lost key across exit");

// A constant that a loop looks its keys up in, like a table of reserved names, rarely has the shape of the objects the
// loop enumerates, so its probe does without the cache.
const reserved = { key: true, ref: true };
function countUnreserved(props) {
    let count = 0;
    for (const name in props) if (!reserved.hasOwnProperty(name)) ++count;
    return count;
}
jit.prepare(countUnreserved);
for (let i = 0; i < 10; ++i) countUnreserved({ key: i, id: i, title: i });
jit.compile(countUnreserved);

// CHECK-FUNCTION: countUnreserved
// CHECK-PASS: enumerated keys
// CHECK: [[NAME:v[0-9]+]] = LoadPropertyIteratorKey
// CHECK: ProbeHasOwnProperty ({{#0x[0-9a-f]+}}, [[NAME]])

if (countUnreserved({ key: 1, id: 2, title: 3 }) !== 2) throw new Error("wrong count");
if (countUnreserved({ key: 1, ref: 2 }) !== 0) throw new Error("wrong count of the constant's own names");

// A constant that the loop itself enumerates always has that shape, so its probe keeps the cache.
const sizes = { small: 1, medium: 2, large: 3 };
function sumOfSizes() {
    let sum = 0;
    for (const name in sizes) sum += sizes[name];
    return sum;
}
jit.prepare(sumOfSizes);
for (let i = 0; i < 10; ++i) sumOfSizes();
jit.compile(sumOfSizes);

// CHECK-FUNCTION: sumOfSizes
// CHECK-PASS: enumerated keys
// CHECK: OpenPropertyIteration ([[SIZES:#0x[0-9a-f]+]])
// CHECK: [[NAME:v[0-9]+]] = LoadPropertyIteratorKey ([[LIST:v[0-9]+]], [[CURSOR:v[0-9]+]])
// CHECK: ProbeKeyedCache cache {{[0-9]+}} ([[SIZES]], [[NAME]], [[LIST]], [[CURSOR]])

if (sumOfSizes() !== 6) throw new Error("wrong sum");
