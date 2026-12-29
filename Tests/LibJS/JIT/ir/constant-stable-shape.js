// OPTIONS: inline-depth=0

// Changing the shape while the caller is suspended must invalidate
// its assumption before it uses the old offset of y.
const point = { x: 2, y: 7 };
function update(change) {
    if (change) {
        delete point.x;
        point.extra = 11;
        point.y = 42;
    }
}

function afterUpdate(change) {
    update(change);
    return point.y;
}

jit.prepare(afterUpdate);
for (let i = 0; i < 10; ++i) afterUpdate(false);
jit.compile(afterUpdate);
if (afterUpdate(false) !== 7 || afterUpdate(true) !== 42) throw new Error("wrong property");
if (jit.isCompiled(afterUpdate) || jit.exitCount(afterUpdate) !== 1) throw new Error("missed invalidation");

// CHECK-FUNCTION: afterUpdate
// CHECK-PASS: frame initialization
// CHECK: CallDirect
// CHECK-NEXT: AssumeValid
// CHECK-NOT: CheckShape
// CHECK-NEXT: LoadNamed +1
