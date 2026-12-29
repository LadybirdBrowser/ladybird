function copyChannels(dst, doubles, ints, bytes) {
    dst[0] = doubles[0];
    dst[1] = ints[0];
    dst[2] = bytes[0];
}

const dst = new Uint8ClampedArray(3);
const doubles = new Float64Array([2.5]);
const ints = new Int32Array([31]);
const bytes = new Uint8Array([200]);
jit.prepare(copyChannels);
for (let i = 0; i < 10; ++i) copyChannels(dst, doubles, ints, bytes);
jit.compile(copyChannels);

for (const [integer, expected] of [
    [-2147483648, 0],
    [-1, 0],
    [0, 0],
    [12, 12],
    [255, 255],
    [256, 255],
    [2147483647, 255],
]) {
    ints[0] = integer;
    copyChannels(dst, doubles, ints, bytes);
    if (dst[0] !== 2 || dst[1] !== expected || dst[2] !== 200) throw new Error("wrong clamped byte");
}

// CHECK-FUNCTION: copyChannels
// CHECK-PASS: bounds check elimination
// CHECK: Float64ToUint8Clamped
// CHECK: CheckElements TypedArray(Uint8Clamped)
// CHECK: StoreElementAt TypedArray(Uint8)
// CHECK: LoadElementAt TypedArray(Int32)
// CHECK: StoreElementAt TypedArray(Uint8Clamped)
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK: StoreElementAt TypedArray(Uint8)
