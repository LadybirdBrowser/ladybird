function keys(object) {
    return Object.keys(object);
}
jit.prepare(keys);
for (let i = 0; i < 10; ++i) keys({ a: i });
jit.compile(keys);

// CHECK-FUNCTION: keys
// CHECK-PASS: dead code elimination
// CHECK: CallIntrinsic ObjectKeys (
