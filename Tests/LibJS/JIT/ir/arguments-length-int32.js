// The passed argument count is an int32, which comparisons use without a check, and a constant index into the
// arguments object is one too.

function second() {
    if (arguments.length <= 1) return 0;
    return arguments[1];
}
jit.prepare(second);
for (let i = 0; i < 10; ++i) second(1, i);
jit.compile(second);

// CHECK-FUNCTION: second
// CHECK-PASS: graph building
// CHECK: [[COUNT:v[0-9]+]]:int32 = ArgumentCount
// CHECK-NOT: CheckInt32
// CHECK: Int32LessThanEquals ([[COUNT]], #i32:1)
// CHECK-NOT: CheckInt32
// CHECK: LoadArgument (#i32:1)
