// %TypedArray%.prototype.set, fill and subarray call their runtime helpers, without a native frame. Where a helper
// declines, the call takes its slow path.

const target = new Uint8Array(16);
const source = new Uint8Array(4);

function set(array, values, offset) {
    array.set(values, offset);
}
jit.prepare(set);
for (let i = 0; i < 10; ++i) set(target, source, i & 7);
jit.compile(set);
set(target, [1, 2], 1);
if (target[1] !== 1 || target[2] !== 2) throw new Error("wrong set");

// CHECK-FUNCTION: set
// CHECK-PASS: graph building
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic TypedArrayPrototypeSet ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty)
// CHECK: CallSlowPath Call
// CHECK-COUNT-0: CallNative

function fill(array, value, start) {
    return array.fill(value, start);
}
jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill(target, i, i & 3);
jit.compile(fill);
if (fill(target, 7, 15)[15] !== 7) throw new Error("wrong fill");

// CHECK-FUNCTION: fill
// CHECK-PASS: graph building
// CHECK: CallIntrinsic TypedArrayPrototypeFill ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

function subarray(array, begin, end) {
    return array.subarray(begin, end);
}
jit.prepare(subarray);
for (let i = 0; i < 10; ++i) subarray(target, i & 3, 8);
jit.compile(subarray);
if (subarray(target, 2, 5).length !== 3) throw new Error("wrong subarray");

// CHECK-FUNCTION: subarray
// CHECK-PASS: graph building
// CHECK: CallIntrinsic TypedArrayPrototypeSubarray ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative
