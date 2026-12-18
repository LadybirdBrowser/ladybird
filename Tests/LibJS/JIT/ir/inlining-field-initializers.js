// REQUIRES: inline-allocation
// The initializers of fields are inlined into the constructor, in an inlined construct and in the code of the
// constructor itself, which checks that it runs for the constructor whose initializers it inlines.

let counter = 0;
class A {
    a = [];
    b = this.a;
    #c = ++counter;
    c() {
        return this.#c;
    }
}
function make() {
    return new A().c();
}
jit.prepare(A);
jit.prepare(make);
for (let i = 0; i < 10; ++i) {
    make();
}
jit.compile(make);
jit.compile(A);

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: AllocateObject
// CHECK-NOT: CallFieldInitializer
// CHECK: AllocateArray
// CHECK-NOT: CallFieldInitializer
// CHECK: AddNamed
// CHECK-NOT: CallFieldInitializer
// CHECK: AddNamed
// CHECK-NOT: CallFieldInitializer
// CHECK: AddNamed
// CHECK-NOT: CallConstruct

// CHECK-FUNCTION: A
// CHECK-PASS: graph building
// CHECK: LoadFrameField Function
// CHECK: CheckValue
// CHECK-NOT: CallFieldInitializer
// CHECK: AllocateArray
// CHECK-NOT: CallFieldInitializer
