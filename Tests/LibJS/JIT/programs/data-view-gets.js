// Compiled code reads the bytes of DataViews inline (and Float16 and BigInt values through runtime helpers). Every
// accessor must read what the builtin reads in both byte orders, for edge values (sign bits, NaN payloads, -0, the
// extremes, subnormals), at unaligned offsets, at the last byte and one past it, in views with offsets and lengths,
// and must throw what the builtin throws for detached buffers, buffers shrunk under the view, other receivers and
// other indices. Flags that are no int32 or boolean, replaced builtins and subclasses must behave as in the
// interpreter.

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

const getters = [
    "getInt8",
    "getUint8",
    "getInt16",
    "getUint16",
    "getInt32",
    "getUint32",
    "getFloat16",
    "getFloat32",
    "getFloat64",
    "getBigInt64",
    "getBigUint64",
];

// One function per accessor, with the byte order absent, constant (both ways) and passed in.
const readers = getters.map(name => ({
    name,
    absent: new Function("view", "index", `return view.${name}(index);`),
    little: new Function("view", "index", `return view.${name}(index, true);`),
    big: new Function("view", "index", `return view.${name}(index, false);`),
    flag: new Function("view", "index", "flag", `return view.${name}(index, flag);`),
}));

// Bytes with sign bits, NaN payloads (signaling and quiet, both signs), infinities, -0, subnormals and the extremes.
const pattern = [
    0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x7f, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xf8, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x7f, 0x80, 0x00, 0x01, 0xff, 0xc0, 0x12, 0x34, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x7c, 0x01, 0xfc, 0x00, 0x7f, 0x7f, 0xff, 0xff, 0x01, 0x02, 0x03, 0x04, 0xfe,
    0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10,
];
const buffer = new ArrayBuffer(80);
new Uint8Array(buffer).set(pattern, 8);
const views = [new DataView(buffer), new DataView(buffer, 8), new DataView(buffer, 13, 40)];

function readAll(reader, view) {
    const results = [];
    for (let index = 0; index <= view.byteLength; ++index) {
        results.push(
            attempt(reader.absent, view, index),
            attempt(reader.little, view, index),
            attempt(reader.big, view, index),
            attempt(reader.flag, view, index, index & 1),
            attempt(reader.flag, view, index, (index & 2) !== 0)
        );
    }
    return results.join(" ");
}

for (const reader of readers) {
    for (let i = 0; i < 40; ++i) {
        reader.absent(views[1], i & 7);
        reader.little(views[1], i & 7);
        reader.big(views[1], i & 7);
        reader.flag(views[1], i & 7, i & 1);
        reader.flag(views[1], i & 7, (i & 2) !== 0);
    }
    for (const view of views) print(reader.name, view.byteOffset, view.byteLength, readAll(reader, view));
}

// Indices and flags that take the slow path, which converts them as the builtin does.
const odd = [-1, -0, 1.5, 2 ** 31, 2 ** 32 + 1, NaN, "3", null, undefined, true, { valueOf: () => 2 }];
const flags = [undefined, null, "", "yes", 0.5, -0, NaN, {}, Symbol.iterator, 2n, 0n];
for (const reader of readers) {
    print(
        reader.name,
        odd.map(index => attempt(reader.flag, views[1], index, true)).join(" "),
        flags.map(flag => attempt(reader.flag, views[1], 4, flag)).join(" ")
    );
}

// Detached buffers, buffers shrunk under the view, and views of resizable and shared buffers.
function readerOf(name) {
    return readers.find(reader => reader.name === name);
}
const int32 = readerOf("getInt32");
const float64 = readerOf("getFloat64");
for (let i = 0; i < 100; ++i) int32.little(views[0], i & 15);
const detachable = new ArrayBuffer(16);
const detachedView = new DataView(detachable, 4);
print("before detaching", attempt(int32.little, detachedView, 0), attempt(float64.big, detachedView, 4));
detachable.transfer();
print("detached", attempt(int32.little, detachedView, 0), attempt(float64.big, detachedView, 4));
const resizable = new ArrayBuffer(32, { maxByteLength: 64 });
new Uint8Array(resizable).set(pattern.slice(0, 32));
const tracking = new DataView(resizable, 4);
const fixed = new DataView(resizable, 4, 16);
const results = [];
for (const length of [32, 64, 20, 12, 4, 0, 24]) {
    resizable.resize(length);
    for (const view of [tracking, fixed])
        results.push(length + ":" + [0, 4, 12, 16, 20].map(index => attempt(int32.big, view, index)).join("/"));
}
print("resizing", results.join(" "));
if (typeof SharedArrayBuffer === "function") {
    const shared = new SharedArrayBuffer(16);
    new Uint8Array(shared).set(pattern.slice(0, 16));
    const growable = new SharedArrayBuffer(16, { maxByteLength: 32 });
    new Uint8Array(growable).set(pattern.slice(16, 32));
    print(
        "shared",
        [new DataView(shared, 2), new DataView(growable, 2)]
            .map(view => [0, 6, 13].map(index => attempt(float64.little, view, index)).join("/"))
            .join(" ")
    );
}

// Other receivers, subclasses and replaced builtins.
class View extends DataView {
    getInt32(index) {
        return "own " + super.getInt32(index);
    }
}
const subclassed = new View(buffer, 8);
const receivers = [subclassed, Object.create(DataView.prototype), new Uint8Array(8), {}, 1, undefined];
print(
    "receivers",
    receivers.map(receiver => attempt(index => DataView.prototype.getInt32.call(receiver, index), 0)).join(" "),
    attempt(int32.absent, subclassed, 0),
    attempt(float64.absent, subclassed, 0)
);
const original = DataView.prototype.getInt32;
DataView.prototype.getInt32 = function (index) {
    return "replaced " + index;
};
print("replaced", attempt(int32.absent, views[0], 4));
DataView.prototype.getInt32 = original;
print("restored", attempt(int32.absent, views[1], 0));
const otherFunction = { getInt32: DataView.prototype.getUint32 };
print("borrowed", attempt(int32.absent, otherFunction, 0));

// Typed arrays and DataViews of one buffer, written and read alternately.
function alternate(bytes, view, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        bytes[i & 7] = i;
        sum += view.getInt32(i & 4, true) + view.getUint16(1 + (i & 3));
        bytes[(i + 3) & 7] = 255 - i;
        sum += view.getFloat32(0) | 0;
    }
    return sum;
}
const shared = new ArrayBuffer(8);
print("alternating", alternate(new Uint8Array(shared), new DataView(shared), 1000));
