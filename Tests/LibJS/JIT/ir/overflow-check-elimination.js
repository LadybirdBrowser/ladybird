// Additions, subtractions and multiplications whose operands' ranges keep the result an int32, and multiplications
// that cannot make -0, stop checking for overflow. The ranges come from masks and shifts, and an index that a bounds
// check made below the elements' count can be incremented.

function multiplyDigits(x, y) {
    return (x & 0x3fff) * (y & 0x3fff) + ((x >> 14) - (y >> 14));
}
jit.prepare(multiplyDigits);
for (let k = 0; k < 10; ++k) multiplyDigits(k * 1000, k * 7000);
jit.compile(multiplyDigits);

// CHECK-FUNCTION: multiplyDigits
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingMul
// CHECK: Int32WrappingSub
// CHECK: Int32WrappingAdd

function next(a, i) {
    return a[i] + (i + 1);
}
jit.prepare(next);
for (let k = 0; k < 10; ++k) next([1, 2, 3], k % 3);
jit.compile(next);

// CHECK-FUNCTION: next
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:1)

// The product of a value that may be negative and one that may be zero could be -0, and products of unknown ranges
// could overflow, so they stay checked.

function products(x, y) {
    return ((x >> 14) * (y & 0x3fff)) | (x * y);
}
jit.prepare(products);
for (let k = 0; k < 10; ++k) products(k * 1000, k * 7000);
jit.compile(products);

// CHECK-FUNCTION: products
// CHECK-PASS: bounds check elimination
// CHECK: Int32Mul
// CHECK: Int32Mul
// CHECK-NOT: Int32WrappingMul

// Every bounds check of an operand narrows its range: a typed array's length has no known range, but the array's
// count below it keeps `j + 1` from overflowing.

function afterBothAccesses(ta, a, i) {
    const j = i & 0x7fffffff;
    return ta[j] + a[j] + (j + 1);
}
jit.prepare(afterBothAccesses);
for (let k = 0; k < 10; ++k) afterBothAccesses(new Int32Array(4), [1, 2, 3, 4], k % 4);
jit.compile(afterBothAccesses);

// CHECK-FUNCTION: afterBothAccesses
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds
// CHECK: CheckBounds
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:1)

// A bounds check against a constant count, like a fixed length typed array's, bounds the index too.

const table = new Int32Array(256);
function lookup(i) {
    return table[i] + (i + 1);
}
jit.prepare(lookup);
for (let k = 0; k < 10; ++k) lookup(k);
jit.compile(lookup);

// CHECK-FUNCTION: lookup
// CHECK-PASS: bounds check elimination
// CHECK: CheckBounds ({{v[0-9]+}}, #i32:256)
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, #i32:1)

// A branch on an index being in bounds bounds it where it holds, like the index of an iteration over an array, which
// it then increments.

function total(a) {
    let s = 0;
    for (const x of a) s = (s + x) | 0;
    return s;
}
jit.prepare(total);
for (let k = 0; k < 10; ++k) total([1, 2, 3, , 5]);
jit.compile(total);

// CHECK-FUNCTION: total
// CHECK-PASS: bounds check elimination
// CHECK: RefineIndexInBounds
// CHECK: [[NEXT:v[0-9]+]]:int32 = Int32WrappingAdd ({{v[0-9]+}}, #i32:1)
// CHECK-NEXT: {{v[0-9]+}} = BoxInt32 ([[NEXT]])

// An unsigned right shift of any int32 by at least one is a non-negative int32, like the bytes of hashes.

function mix(h, x) {
    return (h >>> 24) * 3 + (x & 0xff);
}
jit.prepare(mix);
for (let k = 0; k < 10; ++k) mix(k * 0x1234567, k);
jit.compile(mix);

// CHECK-FUNCTION: mix
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingMul ({{v[0-9]+}}, #i32:3)
// CHECK: Int32WrappingAdd

// These operands have fixed ranges even without a check on the value.
function incrementByte(xs) {
    return xs[0] + 1;
}
function clzPlusOne(x) {
    return Math.clz32(x) + 1;
}
function multiplyWords(xs) {
    return xs[0] * xs[1];
}
function negateByte(xs) {
    return xs[0] * -1;
}
const bytes = new Uint8Array([5]);
const words = new Uint16Array([5, 2]);
for (const [f, x] of [
    [incrementByte, bytes],
    [clzPlusOne, 8],
    [multiplyWords, words],
    [negateByte, bytes],
]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(x);
    jit.compile(f);
}

// CHECK-FUNCTION: incrementByte
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingAdd

// CHECK-FUNCTION: clzPlusOne
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingAdd

// Two unsigned words can overflow, and negating a byte can make -0.
// CHECK-FUNCTION: multiplyWords
// CHECK-PASS: bounds check elimination
// CHECK: Int32Mul

// CHECK-FUNCTION: negateByte
// CHECK-PASS: bounds check elimination
// CHECK: Int32Mul

bytes[0] = 255;
words.fill(65535);
if (incrementByte(bytes) !== 256 || clzPlusOne(0) !== 33 || multiplyWords(words) !== 4294836225)
    throw new Error("Wrong arithmetic on bounded integers");
bytes[0] = 0;
if (!Object.is(negateByte(bytes), -0)) throw new Error("Lost negative zero");

// Neither a positive factor nor squaring a signed value can produce -0.
function signedProducts(x, y) {
    const z = y >> 16;
    return (x >> 16) * 7 + z * z;
}
jit.prepare(signedProducts);
for (let i = 0; i < 10; ++i) signedProducts(i << 16, -i << 16);
jit.compile(signedProducts);

// CHECK-FUNCTION: signedProducts
// CHECK-PASS: bounds check elimination
// CHECK-COUNT-2: Int32WrappingMul

if (signedProducts(-2147483648, -2147483648) !== 1073512448 || !Object.is(signedProducts(0, 0), 0))
    throw new Error("Wrong signed product");

// After a checked subtraction of 4, adding 2 cannot overflow. A wrapping
// subtraction can wrap all the way around to INT32_MAX.
function checkedOffset(x) {
    return (x | 0) - 4 + 2;
}
function wrappingOffset(x) {
    return ((x - 4) | 0) + 2;
}
for (const f of [checkedOffset, wrappingOffset]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(i);
    jit.compile(f);
}

// CHECK-FUNCTION: checkedOffset
// CHECK-PASS: bounds check elimination
// CHECK: Int32Sub
// CHECK: Int32WrappingAdd

// CHECK-FUNCTION: wrappingOffset
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingSub
// CHECK: Int32Add

if (checkedOffset(-2147483648) !== -2147483650 || wrappingOffset(-2147483646) !== 2147483648)
    throw new Error("Wrong offset near overflow");

// Even with a dynamic limit, a checked counter stays on one side of its start.
function countUp(n) {
    let last = 0;
    for (let i = 0; i < n; ++i) last = i - 1;
    return last;
}
function countDown(n) {
    let last = 0;
    for (let i = 0; i > n; --i) last = i + 1;
    return last;
}
function countWrapped(n) {
    let last = 0;
    let x = 0;
    for (let i = 0; i < n; ++i) {
        last = x - 1;
        x = (x + 1073741824) | 0;
    }
    return last;
}
for (const f of [countUp, countDown, countWrapped]) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(f === countDown ? -2 : 2);
    jit.compile(f);
}

// CHECK-FUNCTION: countUp
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingSub
// CHECK: Int32Add

// CHECK-FUNCTION: countDown
// CHECK-PASS: bounds check elimination
// CHECK: Int32WrappingAdd
// CHECK: Int32Sub

// CHECK-FUNCTION: countWrapped
// CHECK-PASS: bounds check elimination
// CHECK: Int32Sub
// CHECK: Int32WrappingAdd

if (countUp(3) !== 1 || countDown(-3) !== -1 || countWrapped(3) !== -2147483649)
    throw new Error("Wrong arithmetic on loop counters");
