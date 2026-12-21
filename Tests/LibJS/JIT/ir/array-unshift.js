// Array.prototype.unshift of one item calls the runtime's unshift of
// simple packed arrays without a native frame. Calls with more items call
// the builtin.

function unshifts(array, item) {
    return array.unshift(item) + array.unshift(item, item);
}
jit.prepare(unshifts);
for (let i = 0; i < 10; ++i) unshifts([1, 2], i);
jit.compile(unshifts);

// CHECK-FUNCTION: unshifts
// CHECK-PASS: graph building
// CHECK-COUNT-1: CallIntrinsic ArrayPrototypeUnshift

if (unshifts([1], 0) !== 6) throw new Error("wrong lengths");

// The runtime's unshift needs a prototype chain without elements, as does the inline push after it, whose check exits
// otherwise. No exit shows that the arrays inherited no elements while the unshifts ran.
function unshiftThenPush(array, item) {
    array.unshift(item);
    return array.push(item);
}
jit.prepare(unshiftThenPush);
for (let i = 0; i < 10; ++i) unshiftThenPush([1, 2], i);
jit.compile(unshiftThenPush);
let pushedLengths = 0;
for (let i = 0; i < 100; ++i) pushedLengths += unshiftThenPush([1, 2, 3], i);
if (pushedLengths !== 500) throw new Error("wrong lengths");
if (jit.exitCount(unshiftThenPush) !== 0) throw new Error("the push exited");

// CHECK-FUNCTION: unshiftThenPush
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeUnshift
// CHECK: CheckAppendableArray
// CHECK-PASS: frame initialization
// CHECK-NOT: CallNative
