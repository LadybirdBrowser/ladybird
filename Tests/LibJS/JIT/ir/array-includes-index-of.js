// Array.prototype.includes and indexOf call the runtime's search of
// simple packed arrays without a native frame, with or without a
// fromIndex.

function search(array, value) {
    return array.indexOf(value) + array.indexOf(value, 1) + (array.includes(value) ? 10 : 0);
}
jit.prepare(search);
for (let i = 0; i < 10; ++i) search([1, 2, 3], i);
jit.compile(search);

// CHECK-FUNCTION: search
// CHECK-PASS: graph building
// CHECK: CallIntrinsic ArrayPrototypeIndexOf ({{v[0-9]+}}, {{v[0-9]+}}, #i32:0)
// CHECK: CallIntrinsic ArrayPrototypeIndexOf
// CHECK: CallIntrinsic ArrayPrototypeIncludes ({{v[0-9]+}}, {{v[0-9]+}}, #i32:0)
// CHECK-NOT: CallNative

if (search([1, 2, 1], 1) !== 12 || search([1, 2], 3) !== -2) throw new Error("wrong searches");
