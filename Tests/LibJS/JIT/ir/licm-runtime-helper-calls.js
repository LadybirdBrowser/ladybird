// A call to a runtime helper such as Math.sin runs no JavaScript and
// cannot change object.weight. Load that property once before the loop.

function weighNodes(node, object) {
    let total = 0;
    for (; node; node = node.next) total = (total + (Math.sin(node.angle) | 0) + object.weight) | 0;
    return total;
}
jit.prepare(weighNodes);
const list = { angle: 1, next: { angle: 2, next: { angle: 3, next: null } } };
for (let i = 0; i < 10; ++i) weighNodes(list, { weight: 2 });
jit.compile(weighNodes);

// CHECK-FUNCTION: weighNodes
// CHECK-PASS: global value numbering
// CHECK: loop:
// CHECK: CallFloat64Sin
// CHECK: LoadNamed +0
// CHECK-PASS: loop invariant code motion
// CHECK: [[WEIGHT:v[0-9]+]] = LoadNamed +0
// CHECK-NEXT: [[INTEGER:v[0-9]+]]:int32 = CheckInt32 ([[WEIGHT]])
// CHECK: loop:
// CHECK: CallFloat64Sin
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, [[INTEGER]])

console.log(weighNodes(list, { weight: 3 }));
