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
