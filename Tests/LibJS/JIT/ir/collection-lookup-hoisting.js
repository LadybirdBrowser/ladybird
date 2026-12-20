// Lookups in keyed collections through runtime helpers make no cells and write
// nothing, so a lookup with loop invariant operands leaves a loop that writes
// no collection.

function countHits(map, key, n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (map.has(key)) count += i & 1;
    return count;
}
jit.prepare(countHits);
const map = new Map([[1, "one"]]);
for (let i = 0; i < 10; ++i) countHits(map, 1, 4);
jit.compile(countHits);
if (countHits(map, 1, 4) !== 2) throw new Error("wrong count");

// CHECK-FUNCTION: countHits
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic MapPrototypeHas
// CHECK: loop:
// CHECK-NOT: CallIntrinsic MapPrototypeHas
// CHECK: Return
