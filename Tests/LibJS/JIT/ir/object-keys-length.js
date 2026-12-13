function sameLength(object, array) {
    const keys = Object.keys(object);
    return array.length === keys.length;
}
jit.prepare(sameLength);
for (let i = 0; i < 10; ++i) sameLength({ a: i }, [i]);
jit.compile(sameLength);

// CHECK-FUNCTION: sameLength
// CHECK-PASS: dead code elimination
// CHECK: [[COUNT:v[0-9]+]]:int32 = CallIntrinsic ObjectKeysLength
// CHECK: CheckNonNegativeInt32 ([[COUNT]])
// CHECK: CheckArray
// CHECK: LoadElementsLength
// CHECK-NOT: LoadElementsLength
