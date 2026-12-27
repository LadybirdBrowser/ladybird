function spliceThree(array, start, count, x, y, z) {
    return array.splice(start, count, x, y, z);
}
jit.prepare(spliceThree);
for (let i = 0; i < 10; ++i) spliceThree([1, 2, 3, 4], 1, 1, 5, 6, 7);
jit.compile(spliceThree);

// CHECK-FUNCTION: spliceThree
// CHECK-PASS: graph building
// CHECK: CallArraySplice
// CHECK-NOT: CallNative
// CHECK: CallSlowPath Call

function deleteOnly(array, start, count) {
    return array.splice(start, count);
}
jit.prepare(deleteOnly);
for (let i = 0; i < 10; ++i) deleteOnly([1, 2, 3, 4], 1, 2);
jit.compile(deleteOnly);

// CHECK-FUNCTION: deleteOnly
// CHECK-PASS: graph building
// CHECK: CallArraySplice true (
// CHECK-NOT: CallNative
// CHECK: CallSlowPath Call

// Nothing uses the array of the removed elements, so the call does not make it.
function deleteStatement(array, start, count) {
    array.splice(start, count);
    return array;
}
jit.prepare(deleteStatement);
for (let i = 0; i < 10; ++i) deleteStatement([1, 2, 3, 4], 1, 2);
jit.compile(deleteStatement);

// CHECK-FUNCTION: deleteStatement
// CHECK-PASS: graph building
// CHECK: CallArraySplice false (
// CHECK-NOT: CallNative
// CHECK: CallSlowPath Call

// The inserted items go on the native stack from wherever they are, so many distinct ones need no registers; past the
// most the helper takes, the call stays a native call.
const names = count => Array.from({ length: count }, (_, index) => "v" + index).join(", ");
(0, eval)("function splice32(a, " + names(32) + ") { return a.splice(1, 1, " + names(32) + "); }");
(0, eval)("function splice33(a, " + names(33) + ") { return a.splice(1, 1, " + names(33) + "); }");
const values = Array.from({ length: 33 }, (_, index) => index);
jit.prepare(splice32);
jit.prepare(splice33);
for (let i = 0; i < 10; ++i) {
    splice32([1, 2, 3], ...values);
    splice33([1, 2, 3], ...values);
}
jit.compile(splice32);
jit.compile(splice33);
const spliced = [1, 2, 3];
if (splice32(spliced, ...values)[0] !== 2 || spliced.length !== 34) throw new Error("wrong splice");

// CHECK-FUNCTION: splice32
// CHECK-PASS: graph building
// CHECK: CallArraySplice

// CHECK-FUNCTION: splice33
// CHECK-PASS: graph building
// CHECK-COUNT-0: CallArraySplice
