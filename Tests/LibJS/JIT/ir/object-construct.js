// new Object() of the Object constructor of the code's realm allocates the object like an empty object literal.

function make(i) {
    const object = new Object();
    object.x = i;
    return object;
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make(i);
jit.compile(make);
if (make(5).x !== 5) throw new Error("wrong object");

// CHECK-FUNCTION: make
// CHECK-PASS: frame initialization
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: AllocateObject
// CHECK-NOT: CallSlowPath CallConstruct
// CHECK: Return
