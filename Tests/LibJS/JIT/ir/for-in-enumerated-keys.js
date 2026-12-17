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
