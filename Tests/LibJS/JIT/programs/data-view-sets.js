// Compiled code writes the bytes of DataViews inline (and Float16 and BigInt values through runtime helpers). Every
// accessor must write the bytes the builtin writes in both byte orders, for edge values (integers out of range,
// fractions, NaN, -0, infinities, floats that round), at unaligned offsets, at the last byte and one past it, in views
// with offsets and lengths, and must throw what the builtin throws, converting other values and indices as the builtin
// does. Typed arrays and DataViews of one buffer, written and read alternately, must see each other's writes.

const setters = [
    "setInt8",
    "setUint8",
    "setInt16",
    "setUint16",
    "setInt32",
    "setUint32",
    "setFloat16",
    "setFloat32",
    "setFloat64",
    "setBigInt64",
    "setBigUint64",
];

const writers = setters.map(name => ({
    name,
    absent: new Function("view", "index", "value", `return view.${name}(index, value);`),
    little: new Function("view", "index", "value", `return view.${name}(index, value, true);`),
    big: new Function("view", "index", "value", `return view.${name}(index, value, false);`),
    flag: new Function("view", "index", "value", "flag", `return view.${name}(index, value, flag);`),
}));

const numbers = [
    0,
    -0,
    1,
    -1,
    127,
    128,
    -129,
    255,
    256,
    32767,
    -32769,
    65535,
    2 ** 31 - 1,
    -(2 ** 31),
    2 ** 31,
    2 ** 32 + 5,
    -(2 ** 53),
    1.5,
    -2.5,
    0.1,
    1 / 3,
    65504,
    65520,
    3.4028235677973366e38,
    1e-46,
    -1e-40,
    1.0000000596046448,
    5e-324,
    Number.MAX_VALUE,
    Infinity,
    -Infinity,
    NaN,
];
const bigints = [0n, 1n, -1n, 2n ** 63n - 1n, -(2n ** 63n), 2n ** 64n - 1n, 2n ** 64n + 3n, -(2n ** 70n) - 5n];

const buffer = new ArrayBuffer(24);
const bytes = new Uint8Array(buffer);
const words = new Uint32Array(buffer);
const views = [new DataView(buffer), new DataView(buffer, 3), new DataView(buffer, 5, 13)];

function attempt(f, ...args) {
    try {
        return String(f(...args));
    } catch (e) {
        return e.constructor.name;
    }
}

// A hash of the outcomes and the bytes they leave, which are too many to print.
let hash = 0;
function mix(n) {
    hash = Math.imul(hash ^ n, 0x01000193);
}

function mixOutcome(f, view, index, value, flag) {
    bytes.fill(0xaa);
    try {
        mix(f(view, index, value, flag) === undefined ? 0 : 1);
    } catch (e) {
        mix(e instanceof RangeError ? 2 : e instanceof TypeError ? 3 : 4);
    }
    for (let i = 0; i < words.length; ++i) mix(words[i]);
}

// Every fourth index, and every index from 8 before the end to one past it.
function indicesOf(view) {
    const indices = [];
    for (let index = 0; index < view.byteLength - 8; index += 4) indices.push(index);
    for (let index = Math.max(0, view.byteLength - 8); index <= view.byteLength + 1; ++index) indices.push(index);
    return indices;
}

function writeAll(writer, view, values) {
    hash = 0x811c9dc5;
    for (const index of indicesOf(view)) {
        for (const value of values) {
            mixOutcome(writer.absent, view, index, value);
            mixOutcome(writer.little, view, index, value);
            mixOutcome(writer.big, view, index, value);
            mixOutcome(writer.flag, view, index, value, index & 1);
            mixOutcome(writer.flag, view, index, value, (index & 2) !== 0);
        }
    }
    return hash >>> 0;
}

for (const writer of writers) {
    const values = writer.name.includes("Big") ? bigints : numbers;
    for (let i = 0; i < 40; ++i) {
        const value = values[i % values.length];
        writer.absent(views[1], i & 7, value);
        writer.little(views[1], i & 7, value);
        writer.big(views[1], i & 7, value);
        writer.flag(views[1], i & 7, value, i & 1);
        writer.flag(views[1], i & 7, value, (i & 2) !== 0);
    }
    for (const view of views) print(writer.name, view.byteOffset, view.byteLength, writeAll(writer, view, values));
}

// Values, indices and flags that take the slow path, which converts them as the builtin does.
const values = ["7", true, null, undefined, { valueOf: () => 9 }, 3n, Symbol.iterator];
const indices = [-1, -0, 1.5, 2 ** 31, NaN, "3", null, undefined, { valueOf: () => 2 }];
const flags = [undefined, null, "", "yes", 0.5, NaN, {}, 2n];
for (const writer of writers) {
    const value = writer.name.includes("Big") ? 5n : 300;
    const results = [];
    for (const other of values) {
        bytes.fill(0);
        results.push(attempt(writer.big, views[1], 2, other) + ":" + bytes.join(""));
    }
    for (const index of indices) {
        bytes.fill(0);
        results.push(attempt(writer.little, views[1], index, value) + ":" + bytes.join(""));
    }
    for (const flag of flags) {
        bytes.fill(0);
        results.push(attempt(writer.flag, views[1], 1, value, flag) + ":" + bytes.join(""));
    }
    print(writer.name, results.join(" "));
}

// NaN payloads written as bytes, copied through a float, keep being NaN.
const nanBytes = new Uint8Array([0x7f, 0xf4, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xa0, 0x00, 0x01]);
const nanView = new DataView(nanBytes.buffer);
function copyFloats(view, n) {
    let nans = 0;
    for (let i = 0; i < n; ++i) {
        const double = view.getFloat64(0);
        const float = view.getFloat32(8);
        view.setFloat64(0, double, true);
        view.setFloat32(8, float, true);
        nans += Number.isNaN(view.getFloat64(0, true)) + Number.isNaN(view.getFloat32(8, true));
        view.setFloat64(0, double);
        view.setFloat32(8, float);
    }
    return nans;
}
print("nans", copyFloats(nanView, 1000));

// Detached buffers and buffers shrunk under the view.
const int32 = writers.find(writer => writer.name === "setInt32");
const float64 = writers.find(writer => writer.name === "setFloat64");
for (let i = 0; i < 100; ++i) int32.little(views[0], i & 15, i);
const detachable = new ArrayBuffer(16);
const detachedView = new DataView(detachable, 4);
print("before detaching", attempt(int32.little, detachedView, 0, 1), attempt(float64.big, detachedView, 4, 2));
detachable.transfer();
print("detached", attempt(int32.little, detachedView, 0, 1), attempt(float64.big, detachedView, 4, 2));
const resizable = new ArrayBuffer(32, { maxByteLength: 64 });
const resizableBytes = new Uint8Array(resizable);
const tracking = new DataView(resizable, 4);
const fixed = new DataView(resizable, 4, 16);
const results = [];
for (const length of [32, 64, 20, 12, 4, 0, 24]) {
    resizable.resize(length);
    for (const view of [tracking, fixed])
        results.push(length + ":" + [0, 4, 12, 16, 20].map(index => attempt(int32.big, view, index, -index)).join("/"));
    results.push(resizableBytes.join(""));
}
print("resizing", results.join(" "));

// Other receivers and replaced builtins.
const receivers = [Object.create(DataView.prototype), new Uint8Array(8), {}, 1, undefined];
print(
    "receivers",
    receivers.map(receiver => attempt(() => DataView.prototype.setInt32.call(receiver, 0, 1))).join(" ")
);
const original = DataView.prototype.setInt32;
DataView.prototype.setInt32 = function (index, value) {
    return "replaced " + index + " " + value;
};
print("replaced", attempt(int32.absent, views[0], 4, 5));
DataView.prototype.setInt32 = original;
print("restored", attempt(int32.absent, views[0], 4, 5), bytes.join(""));

// Typed arrays and DataViews of one buffer, written and read alternately in one function.
function alternate(floats, words, view, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        view.setInt32(4, i * 7, (i & 1) === 0);
        sum += words[1] + words[2];
        words[2] = i;
        sum += view.getInt16(8, true) + view.getUint32(4);
        floats[0] = i / 4;
        sum += view.getFloat64(0, true);
        view.setFloat32(0, -i, false);
        sum += floats[0];
        view.setUint16(2, i, true);
        sum += words[1] + view.getFloat32(0);
    }
    return sum;
}
const shared = new ArrayBuffer(16);
print(
    "alternating",
    alternate(new Float64Array(shared), new Uint16Array(shared, 0, 6), new DataView(shared), 2000),
    new Uint8Array(shared).join("")
);
