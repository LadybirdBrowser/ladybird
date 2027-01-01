function keys(object) {
    return Object.keys(object);
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys({ a: i });
jit.compile(keys);

// CHECK-FUNCTION: keys
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject 0x
// CHECK: AllocateArray with 1 shared elements
// CHECK-COUNT-0: InitializeElement
// CHECK-COUNT-0: CallIntrinsic ObjectKeys

const result = keys({ a: 42 });
result[0] = "changed";
if (keys({ a: 0 })[0] !== "a") throw new Error("shared result");
if (keys({ a: 7, 0: 1 }).join() !== "0,a") throw new Error("missing index");

// Different shapes at one call site still use the helper.
function different(object) {
    return Object.keys(object);
}
jit.prepare(different);
for (let i = 0; i < 10; ++i) different(i & 1 ? { a: i } : { b: i });
jit.compile(different);

// CHECK-FUNCTION: different
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectKeys (

// A read from shared key storage cannot discharge the check on a store.
function replace(keys, value) {
    const previous = keys[0];
    keys[0] = value;
    return previous;
}
const source = { name: 1, hidden: 2 };
jit.prepare(replace);
for (let i = 0; i < 10; ++i) replace(Object.keys(source), i);
jit.compile(replace);

// CHECK-FUNCTION: replace
// CHECK-PASS: dead code elimination
// CHECK: CheckElements PackedOrShared
// CHECK: BranchElementsKind Packed (
// CHECK: StoreElementAt Packed
// CHECK: CallStoreIndexedElement

const names = Object.keys(source);
if (replace(names, "other") !== "name" || names[0] !== "other") throw new Error("failed to replace first key");
if (Object.keys(source)[0] !== "name") throw new Error("overwrote a cached key");
