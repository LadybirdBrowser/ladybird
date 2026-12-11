// A shift that runs no user code can skip the native call frame.
// Both the elements and the length must be read anew after the call.
function take(a) {
    const before = a.length;
    const first = a.shift();
    return [before, first, a[0], a.length];
}
jit.prepare(take);
for (let i = 0; i < 10; ++i) take([1, 2, 3]);
jit.compile(take);

// CHECK-FUNCTION: take
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeShift

function check(a, expected) {
    const result = take(a);
    if (!result.every((value, i) => value === expected[i])) throw new Error("Unexpected shift result");
}
check([1, 2, 3], [3, 1, 2, 2]);
check([, 2], [2, undefined, 2, 1]);
check([], [0, undefined, undefined, 0]);
check({ 0: 42, length: 1, shift: Array.prototype.shift }, [1, 42, undefined, 0]);
