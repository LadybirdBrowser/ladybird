// REQUIRES: inline-allocation

// Keyed additions can reserve inline storage in an allocation that reaches the store through a loop.
// Later calls may still grow the object past the observed offsets.
function copyProperties(source) {
    const target = {};
    for (const key in source) target[key] = source[key];
    return target;
}
jit.prepare(copyProperties);
for (let i = 0; i < 10; ++i) copyProperties({ a: 1, b: 2, c: 3, d: 4 });
jit.compile(copyProperties);
const copy = copyProperties({ a: 1, b: 2, c: 3, d: 4, e: 5 });
if (copy.a !== 1 || copy.e !== 5) throw new Error("failed to grow the copied object");

// CHECK-FUNCTION: copyProperties
// CHECK-PASS: graph building
// CHECK: AllocateObject {{.*}} with 0 properties, room for 4
// CHECK: ProbeKeyedStore
