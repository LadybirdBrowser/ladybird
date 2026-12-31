// Array.prototype.pop of a dense array takes its last element inline, and calls the builtin where the elements would
// give memory back.

function drain(array) {
    let sum = 0;
    while (array.length) sum += array.pop();
    return sum;
}
jit.prepare(drain);
for (let i = 0; i < 10; ++i) drain([1, 2, 3]);
jit.compile(drain);
if (drain([4, 5, 6]) !== 15) throw new Error("wrong pops");
// The check of the array exits where its prototype chain has elements.
for (let i = 0; i < 100; ++i) drain([i, 1, 2]);
if (jit.exitCount(drain) !== 0) throw new Error("the pops exited");

// CHECK-FUNCTION: drain
// CHECK-PASS: frame initialization
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK: CheckAppendableArray
// CHECK: BranchInt32StrictlyEquals ([[LENGTH]], #i32:0)
// CHECK: [[INDEX:v[0-9]+]]:int32 = Int32WrappingSub ([[LENGTH]], #i32:1)
// CHECK: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity
// CHECK: BranchIndexInBounds ([[INDEX]], [[CAPACITY]])
// CHECK: BranchInt32LessThanEquals ([[CAPACITY]], #i32:1024)
// CHECK: [[LAST:v[0-9]+]] = PopElement ({{v[0-9]+}}, [[INDEX]])
// CHECK: EmptyToUndefined ([[LAST]])
// CHECK: CallSlowPath Call
