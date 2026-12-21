// Compiled code calls the byteLength and byteOffset getters of typed arrays and DataViews, the buffer getter of
// DataViews and the byteLength getter of ArrayBuffers through runtime helpers without a native frame. They must return
// what the getters return for views with offsets and explicit lengths, length-tracking views, views of detached
// buffers and of resizable buffers shrunk under them, and views of shared buffers. Receivers the getters throw for
// must throw, and replaced getters must be called.

const show = value => {
    if (typeof value === "object" && value !== null) return value.constructor.name + "(" + value.byteLength + ")";
    return String(value);
};

function get(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const typedArrayByteLength = array => array.byteLength;
const typedArrayByteOffset = array => array.byteOffset;
const dataViewByteLength = view => view.byteLength;
const dataViewByteOffset = view => view.byteOffset;
const dataViewBuffer = view => view.buffer;
const bufferByteLength = buffer => buffer.byteLength;
const getters = [
    typedArrayByteLength,
    typedArrayByteOffset,
    dataViewByteLength,
    dataViewByteOffset,
    dataViewBuffer,
    bufferByteLength,
];

const kinds = [
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    Float16Array,
    Float32Array,
    Float64Array,
    BigInt64Array,
    BigUint64Array,
];

const views = () => {
    const result = [];
    for (const kind of kinds) {
        const buffer = new ArrayBuffer(64);
        result.push(new kind(buffer), new kind(buffer, 8), new kind(buffer, 16, 2), new kind(3));
        const detached = new kind(new ArrayBuffer(32), 8);
        detached.buffer.transfer();
        result.push(detached);
        const resizable = new ArrayBuffer(64, { maxByteLength: 128 });
        const tracking = new kind(resizable, 8);
        const fixed = new kind(resizable, 8, 4);
        resizable.resize(96);
        result.push(tracking, fixed);
        const shrunk = new ArrayBuffer(64, { maxByteLength: 128 });
        const outOfBounds = new kind(shrunk, 32);
        shrunk.resize(16);
        result.push(outOfBounds);
    }
    const buffer = new ArrayBuffer(64);
    result.push(new DataView(buffer), new DataView(buffer, 8), new DataView(buffer, 16, 4));
    const detached = new DataView(new ArrayBuffer(32), 8);
    detached.buffer.transfer();
    result.push(detached);
    const resizable = new ArrayBuffer(64, { maxByteLength: 128 });
    const tracking = new DataView(resizable, 8);
    const fixed = new DataView(resizable, 8, 4);
    resizable.resize(32);
    result.push(tracking, fixed);
    const shrunk = new ArrayBuffer(64, { maxByteLength: 128 });
    const outOfBounds = new DataView(shrunk, 32);
    shrunk.resize(16);
    result.push(outOfBounds);
    if (typeof SharedArrayBuffer === "function") {
        const shared = new SharedArrayBuffer(32);
        result.push(new Int16Array(shared, 2), new DataView(shared, 4), shared);
        const growable = new SharedArrayBuffer(32, { maxByteLength: 64 });
        result.push(new Int16Array(growable, 2), new DataView(growable, 4), growable);
    }
    const resizableBuffer = new ArrayBuffer(8, { maxByteLength: 16 });
    resizableBuffer.resize(12);
    const detachedBuffer = new ArrayBuffer(8);
    detachedBuffer.transfer();
    result.push(new ArrayBuffer(0), new ArrayBuffer(24), resizableBuffer, detachedBuffer);
    result.push(Object.create(Uint8Array.prototype), Object.create(DataView.prototype));
    result.push(Object.create(ArrayBuffer.prototype), {}, 1);
    return result;
};

// Each getter, warmed up on receivers it is for, then called on every receiver.
const warmUpReceivers = [
    [typedArrayByteLength, typedArrayByteOffset, () => [new Uint8Array(4), new Float64Array(new ArrayBuffer(32), 8)]],
    [dataViewByteLength, dataViewByteOffset, () => [new DataView(new ArrayBuffer(8), 2)]],
    [dataViewBuffer, dataViewBuffer, () => [new DataView(new ArrayBuffer(8), 2)]],
    [bufferByteLength, bufferByteLength, () => [new ArrayBuffer(8)]],
];
for (const getter of getters) {
    const [, , receivers] = warmUpReceivers.find(entry => entry[0] === getter || entry[1] === getter);
    const warm = receivers();
    for (let i = 0; i < 500; ++i) getter(warm[i % warm.length]);
    print(
        getter.toString().split("=>")[1].trim(),
        views()
            .map(receiver => get(getter, receiver))
            .join(" ")
    );
}

// A getter whose site saw it once is no longer called once it is replaced, also by another accessor.
function byteLengthOf(object) {
    return object.byteLength;
}
const array = new Float64Array(4);
const view = new DataView(new ArrayBuffer(12));
for (let i = 0; i < 500; ++i) byteLengthOf(array) + byteLengthOf(view);
const typedArrayPrototype = Object.getPrototypeOf(Uint8Array.prototype);
const typedArrayDescriptor = Object.getOwnPropertyDescriptor(typedArrayPrototype, "byteLength");
const dataViewDescriptor = Object.getOwnPropertyDescriptor(DataView.prototype, "byteLength");
Object.defineProperty(typedArrayPrototype, "byteLength", { get: () => "replaced", configurable: true });
Object.defineProperty(DataView.prototype, "byteLength", { get: () => "replaced too", configurable: true });
print("replaced", byteLengthOf(array), byteLengthOf(view));
Object.defineProperty(typedArrayPrototype, "byteLength", typedArrayDescriptor);
Object.defineProperty(DataView.prototype, "byteLength", dataViewDescriptor);
print("restored", byteLengthOf(array), byteLengthOf(view));

// Lengths read in a loop that may move them out of it must see the changes calls in the loop make.
function lengthsWhileResizing(buffer, view, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(view.byteLength + ":" + view.byteOffset + ":" + buffer.byteLength);
        view.setUint8(0, i);
        if (i === 3) buffer.resize(16);
        if (i === 5) buffer.resize(4);
        if (i === 7) buffer.resize(40);
    }
    return results.join();
}
for (let i = 0; i < 50; ++i) {
    const buffer = new ArrayBuffer(32, { maxByteLength: 64 });
    lengthsWhileResizing(buffer, new DataView(buffer, 2), 3);
}
const resizedBuffer = new ArrayBuffer(32, { maxByteLength: 64 });
print("resizing", lengthsWhileResizing(resizedBuffer, new DataView(resizedBuffer, 2), 10));

function lengthsWhileDetaching(array, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(array.byteLength + ":" + array.byteOffset);
        if (i === 4) array.buffer.transfer();
    }
    return results.join();
}
for (let i = 0; i < 50; ++i) lengthsWhileDetaching(new Int32Array(new ArrayBuffer(32), 4), 3);
print("detaching", lengthsWhileDetaching(new Int32Array(new ArrayBuffer(32), 4), 8));
