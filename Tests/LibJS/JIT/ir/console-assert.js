// console.assert compiles to a branch on its condition: a truthy condition does nothing, and a falsy one calls the
// builtin in a cold slow path, which reports the assertion. A constant condition that holds leaves no branch either.

function check(value, message) {
    console.assert(value > 0, message, value);
    return value;
}
jit.prepare(check);
for (let i = 1; i < 10; ++i) check(i, "not positive");
jit.compile(check);

// CHECK-FUNCTION: check
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: CallNative
// CHECK: BranchBool
// CHECK: cold
// CHECK-NEXT: Jump
// CHECK: cold
// CHECK-NEXT: CallSlowPath Call

function truthiness(value) {
    console.assert(value);
    return 1;
}
jit.prepare(truthiness);
for (let i = 1; i < 10; ++i) truthiness("text " + i);
jit.compile(truthiness);

// CHECK-FUNCTION: truthiness
// CHECK-PASS: graph building
// CHECK: BranchTruthy
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: CallNative

function constant() {
    console.assert(true);
    console.assert(1, "never reported");
    return 1;
}
jit.prepare(constant);
for (let i = 0; i < 10; ++i) constant();
jit.compile(constant);

// CHECK-FUNCTION: constant
// CHECK-PASS: frame initialization
// CHECK-COUNT-0: CallNative
// CHECK-COUNT-0: CallSlowPath
// CHECK-COUNT-0: Branch

if (check(3, "unused") !== 3 || truthiness({}) !== 1 || constant() !== 1) throw new Error("wrong results");
