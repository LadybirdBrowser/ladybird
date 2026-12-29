// A store that preserves the value supplies a following load at the same index.
function replace(a, i, x) {
    a[i] = x;
    return a[i];
}

const a = [1, 2, 3];
jit.prepare(replace);
for (let i = 0; i < 16; ++i) replace(a, i % a.length, i);
jit.compile(replace);

// CHECK-FUNCTION: replace
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt Packed ({{v[0-9]+}}, {{v[0-9]+}}, [[VALUE:v[0-9]+]])
// CHECK-NOT: LoadElementAt
// CHECK: Return ([[VALUE]])

const object = {};
if (replace(a, 2, object) !== object || a[2] !== object) throw new Error("packed element");

const ints = new Int32Array(16);
const doubles = new Float64Array(16);
const bytes = new Uint8Array(16);
const floats = new Float32Array(16);

function writeInt(i, x) {
    ints[i] = x;
    return ints[i];
}

function writeDouble(i, x) {
    doubles[i] = x;
    return doubles[i];
}

function writeByte(i, x) {
    bytes[i] = x;
    return bytes[i];
}

function writeFloat(i, x) {
    floats[i] = x;
    return floats[i];
}

for (const f of [writeInt, writeDouble, writeByte, writeFloat]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) f(i, f === writeDouble || f === writeFloat ? i + 0.1 : i);
    jit.compile(f);
}

// CHECK-FUNCTION: writeInt
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK-COUNT-0: LoadElementAt

// CHECK-FUNCTION: writeDouble
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt TypedArray(Float64)
// CHECK-COUNT-0: LoadElementAt

// CHECK-FUNCTION: writeByte
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt TypedArray(Uint8)
// CHECK: LoadElementAt TypedArray(Uint8)

// CHECK-FUNCTION: writeFloat
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt TypedArray(Float32)
// CHECK: LoadElementAt TypedArray(Float32)

if (writeInt(0, -42) !== -42 || !Object.is(writeDouble(0, -0), -0)) throw new Error("full width");
if (writeByte(0, -1) !== 255 || writeFloat(0, 0.1) !== Math.fround(0.1)) throw new Error("narrowing");
if (writeInt(16, 1) !== undefined) throw new Error("out of bounds");

// Another view can change the stored value.
function overwrite(other, i, x) {
    ints[i] = x;
    other[i] = 123;
    return ints[i];
}

const other = new Int32Array(16);
jit.prepare(overwrite);
for (let i = 0; i < 16; ++i) overwrite(other, i, i);
jit.compile(overwrite);

// CHECK-FUNCTION: overwrite
// CHECK-PASS: frame initialization
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK: LoadElementAt TypedArray(Int32)

if (overwrite(new Int32Array(ints.buffer), 2, 42) !== 123) throw new Error("alias");
