function keys(object) {
    return Object.keys(object);
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys({ a: i });
jit.compile(keys);

// CHECK-FUNCTION: keys
// CHECK-PASS: dead code elimination
// CHECK: BranchPlainNamedObject 0x
// CHECK: AllocateArray with 1 elements
// CHECK: InitializeElement [0]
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
