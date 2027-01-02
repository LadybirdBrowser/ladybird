// The next key of a for-in loop is built as IR: while the property iterator
// cache still holds the object's keys, the key at the cursor comes from the
// cache, and the code exits otherwise. Each path then branches to its side of
// the loop's test of whether the keys are done, so the loop's body reads the
// key from the cache. The receiver is checked and its address taken once, before
// the loop.

function keys(o) {
    let s = "";
    for (const k in o) s += k;
    return s;
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys({ a: 1, b: 2, c: 3 });
jit.compile(keys);

// CHECK-FUNCTION: keys
// CHECK-PASS: graph building
// CHECK: [[RECEIVER:v[0-9]+]] = CheckObject ({{v[0-9]+}})
// CHECK-NEXT: [[OBJECT:v[0-9]+]]:pointer = CellAddress ([[RECEIVER]])
// CHECK-NEXT: [[CACHE:v[0-9]+]]:pointer = CellAddress ({{v[0-9]+}})
// CHECK-NEXT: BranchPropertyIteratorCacheValid ([[OBJECT]], [[CACHE]])
// CHECK: BranchInt32Value ([[CURSOR:v[0-9]+]])
// CHECK: Exit SlowPath
// CHECK: [[REFINED:v[0-9]+]] = RefineInt32Value ([[CURSOR]])
// CHECK-NEXT: [[INDEX:v[0-9]+]]:int32 = UnboxInt32 ([[REFINED]])
// CHECK-NEXT: [[COUNT:v[0-9]+]]:int32 = LoadPropertyIteratorKeyCount ([[CACHE]])
// CHECK-NEXT: BranchIndexInBounds ([[INDEX]], [[COUNT]])
// CHECK: [[IN_BOUNDS:v[0-9]+]]:int32 = RefineIndexInBounds ([[INDEX]], [[COUNT]])
// CHECK-NEXT: LoadPropertyIteratorKey ([[CACHE]], [[IN_BOUNDS]])
// CHECK-NEXT: Int32WrappingAdd ([[IN_BOUNDS]], #i32:1)
// CHECK-NOT: CallSlowPath ObjectPropertyIteratorNext
// CHECK-PASS: branch splitting
// CHECK: [[KEY:v[0-9]+]] = LoadPropertyIteratorKey
// CHECK-NOT: Phi ([[KEY]]
// CHECK: CallSlowPath Add {{@[0-9]+}} ({{v[0-9]+}}, [[KEY]])
// CHECK-PASS: frame initialization
// CHECK: CheckObject ({{v[0-9]+}})
// CHECK: [[I:v[0-9]+]]:int32 = Phi (#i32:0,
// CHECK-NOT: CheckObject
// CHECK-NOT: CellAddress
// CHECK-NOT: BoxInt32 ([[I]])
// CHECK: BranchPropertyIteratorCacheValid
// CHECK: BranchIndexInBounds ([[I]],

console.log(keys({ x: 1, y: 2 }));

// Callees with for-in loops are inlined, and their loops are built the same way.

function countKeys(o) {
    let n = 0;
    for (const k in o) ++n;
    return n;
}
function countKeysOfBoth(a, b) {
    return countKeys(a) + countKeys(b);
}
jit.prepare(countKeys);
jit.prepare(countKeysOfBoth);
for (let i = 0; i < 10; ++i) countKeysOfBoth({ a: 1 }, { b: 2, c: 3 });
jit.compile(countKeysOfBoth);

// CHECK-FUNCTION: countKeysOfBoth
// CHECK-PASS: frame initialization
// CHECK-NOT: CallDirect
// CHECK-COUNT-2: LoadPropertyIteratorKeyCount

console.log(countKeysOfBoth({ x: 1 }, { y: 2, z: 3 }));

// The outer loop and the last one can split together. The inner
// loop uses the outer key in its body and in its frame states, so
// its split has to see the outer loop's edits.
function nestedKeys(lhs, rhs) {
    let n = 0;
    for (const outer in lhs) {
        for (const inner in rhs) n += lhs[outer] - rhs[inner];
    }
    for (const key in rhs) n += rhs[key];
    return n;
}
jit.prepare(nestedKeys);
const lhs = { a: 10, b: 3, c: 2 };
const rhs = { x: 2, y: 1 };
for (let i = 0; i < 16; ++i) nestedKeys(lhs, rhs);
jit.compile(nestedKeys);

// CHECK-FUNCTION: nestedKeys
// CHECK-PASS: branch splitting
// CHECK: [[OUTER:v[0-9]+]] = LoadPropertyIteratorKey (
// CHECK: [[INNER:v[0-9]+]] = LoadPropertyIteratorKey (
// CHECK: CallSlowPath GetByValue {{@[0-9]+}} ({{v[0-9]+}}, [[OUTER]])
// CHECK: CallSlowPath GetByValue {{@[0-9]+}} ({{v[0-9]+}}, [[INNER]])
// CHECK: [[LAST:v[0-9]+]] = LoadPropertyIteratorKey (
// CHECK: CallSlowPath GetByValue {{@[0-9]+}} ({{v[0-9]+}}, [[LAST]])

if (nestedKeys(lhs, rhs) !== 24) throw new Error("Wrong keys after splitting");
lhs.a = "4";
if (nestedKeys(lhs, rhs) !== 12) throw new Error("Wrong keys after exit");
