// REQUIRES: inline-allocation
// A construct is not inlined if a constructor adds more private methods and fields than an object gets before its shape
// becomes a dictionary shape.

const fields = Array.from({ length: 128 }, (_, i) => `#f${i} = 1;`).join("");
const Few = eval(`(class { ${fields} })`);
const Many = eval(`(class { #m() {} ${fields} })`);
const ManyDerived = eval(`(class extends (class {}) { #m() {} ${fields} })`);
function makeFew() {
    return new Few();
}
function makeMany() {
    return new Many();
}
function makeManyDerived() {
    return new ManyDerived();
}
jit.prepare(makeFew);
jit.prepare(makeMany);
jit.prepare(makeManyDerived);
for (let i = 0; i < 10; ++i) {
    makeFew();
    makeMany();
    makeManyDerived();
}
jit.compile(makeFew);
jit.compile(makeMany);
jit.compile(makeManyDerived);

// CHECK-FUNCTION: makeFew
// CHECK-PASS: graph building
// CHECK-NOT: CallConstruct
// CHECK: AllocateObject
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: makeMany
// CHECK-PASS: graph building
// CHECK-NOT: AllocateObject
// CHECK: CallConstruct

// CHECK-FUNCTION: makeManyDerived
// CHECK-PASS: graph building
// CHECK-NOT: AllocateObject
// CHECK: CallConstruct
