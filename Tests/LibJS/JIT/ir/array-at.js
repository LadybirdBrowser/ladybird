// Array.prototype.at of an int32 index reads an element of a packed or
// holey array inline, counting a negative index from the end, like
// String.prototype.at. Indices outside the array give undefined.

function ends(array, i) {
    return array.at(-1) + array.at(i);
}
jit.prepare(ends);
for (let i = 0; i < 10; ++i) ends([1, 2, 3, 4, 5], i - 5);
jit.compile(ends);

// CHECK-FUNCTION: ends
// CHECK-PASS: graph building
// CHECK: BranchElementsKind Holey
// CHECK: BranchMagicalLength
// CHECK: [[LENGTH:v[0-9]+]]:int32 = RefineInt32GreaterThanEquals
// CHECK-NEXT: [[SIGN:v[0-9]+]]:int32 = Int32RightShift ([[I:v[0-9]+]], #i32:31)
// CHECK-NEXT: [[OFFSET:v[0-9]+]]:int32 = Int32BitwiseAnd ([[SIGN]], [[LENGTH]])
// CHECK-NEXT: [[INDEX:v[0-9]+]]:int32 = Int32WrappingAdd ([[I]], [[OFFSET]])
// CHECK: BranchIndexInBounds ([[INDEX]], {{v[0-9]+}})
// CHECK: LoadElementAt
// CHECK-NOT: CallNative

if (ends([1, 2, 3], 1) !== 5 || ends([1, 2, 3], -3) !== 4 || !Number.isNaN(ends([1, 2, 3], 3)))
    throw new Error("wrong elements");
