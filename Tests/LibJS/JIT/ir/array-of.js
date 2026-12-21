// REQUIRES: inline-allocation
// Array.of on the Array constructor of the realm of the code allocates
// the array like an array literal. The this value needs no check where it
// is that constant.

function make(value) {
    return Array.of(value, value + 1);
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make(i);
jit.compile(make);

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: CheckValue
// CHECK: AllocateArray with 2 elements
// CHECK-NOT: CallNative

if (make(1)[1] !== 2) throw new Error("wrong elements");
