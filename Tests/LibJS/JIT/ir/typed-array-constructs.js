// `new T(length)` and `new T()` of a typed array constructor T that the site saw call its runtime helper with the
// constructor and an int32 length, without a native frame. Other lengths take the slow path, where the helper declines
// too.

function make(length) {
    return new Float64Array(length);
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make(i);
jit.compile(make);
if (make(3).length !== 3) throw new Error("wrong length");

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: BranchInt32Value
// CHECK: [[ARRAY:v[0-9]+]] = CallIntrinsic NewTypedArray ({{#[0-9a-fx]+}}, {{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[ARRAY]], #empty)
// CHECK: CallSlowPath CallConstruct

function makeEmpty() {
    return new Uint8Array();
}
jit.prepare(makeEmpty);
for (let i = 0; i < 10; ++i) makeEmpty();
jit.compile(makeEmpty);
if (makeEmpty().length !== 0) throw new Error("wrong length");

// CHECK-FUNCTION: makeEmpty
// CHECK-PASS: graph building
// CHECK: CallIntrinsic NewTypedArray ({{#[0-9a-fx]+}}, #i32:0)
