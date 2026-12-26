// Returns make the empty value `undefined`, which the code only has to do for values that may be empty: properties and
// the results of calls never are.

function named(object) {
    return object.x;
}
jit.prepare(named);
for (let i = 0; i < 10; ++i) named({ x: i });
jit.compile(named);

// CHECK-FUNCTION: named
// CHECK-PASS: graph building
// CHECK: [[LOADED:v[0-9]+]] = LoadNamed
// CHECK-NEXT: Return ([[LOADED]])

function either(object, useSecond) {
    return useSecond ? object.y : object.x;
}
jit.prepare(either);
for (let i = 0; i < 10; ++i) either({ x: i, y: 1 }, (i & 1) === 0);
jit.compile(either);

// CHECK-FUNCTION: either
// CHECK-PASS: dead code elimination
// CHECK-NOT: EmptyToUndefined

console.log(named({ x: 1 }), either({ x: 1, y: 2 }, true), either({ x: 1, y: 2 }, false));
