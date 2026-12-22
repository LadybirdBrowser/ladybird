// Compiled code runs the functions of Atomics that access an element of an integer typed array inline. Every function
// must give what the builtin gives for every integer element type, over shared and plain buffers, for edge operands
// (sign bits, values above 2^31, doubles, NaN, infinities, -0) and at the last index, and must throw what the builtin
// throws for clamped, float and BigInt elements, other receivers, indices out of bounds and of other types, detached
// buffers, and buffers shrunk under the view. Sites that warmed up with one kind of typed array must keep working when
// another one comes.
// Atomics.isLockFree and Atomics.pause run inline too.

const show = value => {
    if (typeof value === "number" && Object.is(value, -0)) return "-0";
    if (typeof value === "bigint") return value + "n";
    return String(value);
};

function attempt(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return e.constructor.name;
    }
}

const load = (array, index) => Atomics.load(array, index);
const store = (array, index, value) => Atomics.store(array, index, value);
const add = (array, index, value) => Atomics.add(array, index, value);
const sub = (array, index, value) => Atomics.sub(array, index, value);
const and = (array, index, value) => Atomics.and(array, index, value);
const or = (array, index, value) => Atomics.or(array, index, value);
const xor = (array, index, value) => Atomics.xor(array, index, value);
const exchange = (array, index, value) => Atomics.exchange(array, index, value);
const compareExchange = (array, index, expected, replacement) =>
    Atomics.compareExchange(array, index, expected, replacement);
const operations = { store, add, sub, and, or, xor, exchange };

const integerKinds = [Int8Array, Uint8Array, Int16Array, Uint16Array, Int32Array, Uint32Array];
const otherKinds = [Uint8ClampedArray, Float32Array, Float64Array, BigInt64Array, BigUint64Array];
const operands = [
    0,
    1,
    -1,
    127,
    128,
    255,
    256,
    0x7fff,
    0x8000,
    0xffff,
    0x7fffffff,
    -0x80000000,
    0x9e3779b9,
    2 ** 32 + 3,
];
const doubles = [-0, 0.5, -1.5, 2 ** 31, 2 ** 40 + 7, -(2 ** 33) - 9, 1e21, NaN, Infinity, -Infinity, 4294967295.75];

function buffers(byteLength) {
    return [new SharedArrayBuffer(byteLength), new ArrayBuffer(byteLength)];
}

// Warm every site up on an Int32Array over a SharedArrayBuffer first.
const warm = new Int32Array(new SharedArrayBuffer(16));
for (let i = 0; i < 200; ++i) {
    load(warm, i & 3);
    compareExchange(warm, i & 3, i, i + 1);
    for (const operation of Object.values(operations)) operation(warm, i & 3, i);
}

// Every operation, element type and buffer, with int32 and double operands, at the first and the last index.
for (const Kind of integerKinds) {
    for (const buffer of buffers(4 * Kind.BYTES_PER_ELEMENT)) {
        const array = new Kind(buffer);
        const shared = buffer instanceof SharedArrayBuffer ? "shared" : "plain";
        for (const [name, operation] of Object.entries(operations)) {
            const results = [];
            for (const value of [...operands, ...doubles]) {
                array[3] = 0x5a5a5a5a;
                results.push(attempt(operation, array, 3, value) + "/" + attempt(load, array, 3));
                results.push(attempt(operation, array, 0, value) + "/" + array[0]);
            }
            print(Kind.name, shared, name, results.join(" "));
        }
        const results = [];
        for (const expected of [0, 0x12345678, -1, 0x9e3779b9, 2 ** 32 + 0x78, 0.5, NaN]) {
            for (const replacement of [7, -2, 0xfedcba98, -0, 1e10]) {
                array[1] = 0x12345678;
                results.push(attempt(compareExchange, array, 1, expected, replacement) + "/" + array[1]);
            }
        }
        print(Kind.name, shared, "compareExchange", results.join(" "));
    }
}

// Views with offsets and lengths, and every index around both ends.
const offsetBuffer = new SharedArrayBuffer(64);
for (const view of [
    new Int16Array(offsetBuffer, 6, 5),
    new Uint32Array(offsetBuffer, 8, 3),
    new Int8Array(offsetBuffer, 63),
]) {
    const results = [];
    for (let index = -1; index <= view.length; ++index)
        results.push(attempt(add, view, index, 1000 + index) + "/" + attempt(load, view, index));
    print("offsets", view.constructor.name, view.byteOffset, view.length, results.join(" "));
}

// Clamped, float and BigInt elements throw as the builtin does, or work with BigInt operands.
for (const Kind of otherKinds) {
    const array = new Kind(new SharedArrayBuffer(4 * Kind.BYTES_PER_ELEMENT));
    const operand = Kind.name.startsWith("Big") ? 3n : 3;
    print(
        "other",
        Kind.name,
        attempt(load, array, 1),
        attempt(store, array, 1, operand),
        attempt(add, array, 1, operand),
        attempt(compareExchange, array, 1, operand, operand),
        attempt(load, array, 1)
    );
}

// Indices and operands of other types take the slow path, which converts them as the builtin does.
const array = new Int32Array(new SharedArrayBuffer(16));
const oddIndices = [-1, -0, 1.5, 2 ** 31, 2 ** 32 + 1, NaN, "2", null, undefined, true, { valueOf: () => 3 }, 4, 1e9];
const oddValues = ["7", null, undefined, true, { valueOf: () => 9 }, 5n, Symbol.iterator];
for (const [name, operation] of Object.entries(operations)) {
    print(
        "odd",
        name,
        oddIndices.map(index => attempt(operation, array, index, 1)).join(" "),
        oddValues.map(value => attempt(operation, array, 2, value) + "/" + array[2]).join(" ")
    );
}
print("odd load", oddIndices.map(index => attempt(load, array, index)).join(" "));
print(
    "odd compareExchange",
    oddValues.map(value => attempt(compareExchange, array, 2, value, value) + "/" + array[2]).join(" ")
);

// Other receivers.
const receivers = [new DataView(new SharedArrayBuffer(8)), [1, 2], {}, 1, undefined, null, "abc"];
print("receivers", receivers.map(receiver => attempt(add, receiver, 0, 1)).join(" "));
print("receivers", receivers.map(receiver => attempt(load, receiver, 0)).join(" "));

// Detached buffers and buffers shrunk under the view.
const detachable = new ArrayBuffer(16);
const detachedView = new Int32Array(detachable);
print("before detaching", attempt(add, detachedView, 1, 5), attempt(load, detachedView, 1));
detachable.transfer();
print("detached", attempt(add, detachedView, 1, 5), attempt(load, detachedView, 1), attempt(store, detachedView, 1, 2));
const resizable = new ArrayBuffer(16, { maxByteLength: 32 });
const tracking = new Int16Array(resizable);
const fixed = new Int16Array(resizable, 4, 4);
const resized = [];
for (const length of [16, 32, 10, 6, 0, 24]) {
    resizable.resize(length);
    for (const view of [tracking, fixed])
        resized.push(length + ":" + [0, 2, 3, 4, 11].map(index => attempt(add, view, index, 1)).join("/"));
}
print("resizing", resized.join(" "));
const growable = new SharedArrayBuffer(8, { maxByteLength: 16 });
const growing = new Int32Array(growable);
const grown = [attempt(add, growing, 1, 4), attempt(add, growing, 2, 4)];
growable.grow(16);
grown.push(attempt(add, growing, 2, 4), attempt(load, growing, 2), attempt(load, growing, 3));
print("growing", grown.join(" "));

// A site that saw only Int32Array keeps working for the other kinds, in compiled code.
function addOne(array) {
    return Atomics.add(array, 1, 0x80000001);
}
for (let i = 0; i < 300; ++i) addOne(warm);
print(
    "later kinds",
    integerKinds.map(Kind => addOne(new Kind(new SharedArrayBuffer(8))) + "/" + addOne(new Kind(8))).join(" "),
    otherKinds.map(Kind => attempt(addOne, new Kind(8))).join(" ")
);

// Atomics.isLockFree of int32 sizes, and of others; Atomics.pause with and without an argument.
function isLockFree(size) {
    return Atomics.isLockFree(size);
}
function pause(argument) {
    return Atomics.pause(argument);
}
for (let i = 0; i < 300; ++i) {
    isLockFree(i & 15);
    pause(i);
}
print(
    "isLockFree",
    [-1, 0, 1, 2, 3, 4, 5, 8, 16, 31, 32, 33, 64, 2 ** 31 - 1, -(2 ** 31)].map(isLockFree).join(" "),
    [4.0, 4.5, "4", null, true, NaN, Infinity].map(size => attempt(isLockFree, size)).join(" ")
);
print("pause", attempt(pause), attempt(pause, 5), attempt(pause, -0));

// Replaced builtins.
const original = Atomics.add;
Atomics.add = (array, index, value) => "replaced " + value;
print("replaced", attempt(add, array, 0, 1), attempt(addOne, warm));
Atomics.add = original;
print("restored", attempt(add, array, 0, 1), attempt(addOne, warm));
