// Compiled code calls %TypedArray%.prototype.set, fill and subarray, ArrayBuffer.isView, the buffer and @@toStringTag
// getters of typed arrays, the byteLength getter of SharedArrayBuffers and the ArrayBuffer and SharedArrayBuffer
// constructors through runtime helpers. They must do what the builtins do: for overlapping ranges in one buffer,
// clamped, float and BigInt elements, length-tracking and out-of-bounds views, shared buffers, arguments whose
// conversions detach or resize the buffer, replaced constructors and species, and arguments that throw.

const show = array => Array.from(array).join(",");

function attempt(f, ...args) {
    try {
        return f(...args);
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function set(target, source, offset) {
    target.set(source, offset);
    return show(target);
}
function setNoOffset(target, source) {
    target.set(source);
    return show(target);
}
for (let i = 0; i < 300; ++i) {
    set(new Uint8Array(8), new Uint8Array(4), i & 3);
    setNoOffset(new Uint8Array(8), new Uint8Array(4));
}

print(
    "same kind",
    set(new Uint8Array(6), new Uint8Array([1, 2, 3]), 2),
    setNoOffset(new Int8Array(3), new Int8Array([-1]))
);
print(
    "convert",
    set(new Float32Array(3), new Int16Array([-2, 300]), 1),
    set(new Uint8ClampedArray(3), new Float64Array([-5, 1.5, 300]), 0)
);
print("clamped from uint8", set(new Uint8ClampedArray(3), new Uint8Array([7, 255]), 1));
print(
    "bigint",
    set(new BigInt64Array(3), new BigUint64Array([2n ** 64n - 1n]), 1),
    attempt(set, new BigInt64Array(2), new Int8Array(1), 0)
);
print(
    "array",
    set(new Float64Array(5), [1.5, "2", true, null, undefined], 0),
    set(new Uint8ClampedArray(3), [-1, 2.5, 400], 0)
);
print("array holes", set(new Int8Array(3), [1, , 3], 0), set(new Int8Array(3), [], 3));
print("array of objects", set(new Int8Array(3), [1, { valueOf: () => 9 }, 3], 0));
print("bigint array", set(new BigInt64Array(2), [1n, -2n], 0), attempt(set, new BigInt64Array(2), [1, 2], 0));
print(
    "ranges",
    attempt(set, new Uint8Array(4), new Uint8Array(3), 2),
    attempt(set, new Uint8Array(4), [1, 2, 3], 2),
    attempt(set, new Uint8Array(4), [1], -1),
    attempt(set, new Uint8Array(4), [1], Infinity)
);

// Overlapping ranges in one buffer move as if copied from a clone.
const overlap = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
overlap.set(overlap.subarray(0, 5), 2);
const overlapBack = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
overlapBack.set(overlapBack.subarray(3, 8), 0);
const overlapWide = new Uint8Array(new ArrayBuffer(16));
overlapWide.set([1, 2, 3, 4, 5, 6, 7, 8]);
new Uint16Array(overlapWide.buffer, 2, 4).set(new Uint8Array(overlapWide.buffer, 0, 4));
print("overlap", show(overlap), show(overlapBack), show(overlapWide));
const words = new Int32Array([1, 2, 3, 4]);
new Uint32Array(words.buffer, 4).set(new Int32Array(words.buffer, 0, 3));
print("overlap same encoding", show(words));

// A source or target detached or resized while the offset converts.
const detachSource = new Uint8Array(new ArrayBuffer(4));
print(
    "detach source",
    attempt(set, new Uint8Array(8), detachSource, { valueOf: () => (detachSource.buffer.transfer(), 0) })
);
const detachTarget = new Uint8Array(new ArrayBuffer(4));
print("detach target", attempt(set, detachTarget, [1, 2], { valueOf: () => (detachTarget.buffer.transfer(), 0) }));
const resizable = new ArrayBuffer(8, { maxByteLength: 16 });
const tracking = new Uint8Array(resizable);
print("resize target", attempt(set, tracking, [1, 2, 3], { valueOf: () => (resizable.resize(2), 0) }));
resizable.resize(8);
const shrinkingElement = { valueOf: () => (resizable.resize(1), 5) };
print("resize in element", attempt(set, tracking, [1, shrinkingElement, 3], 0), tracking.length);
resizable.resize(8);
print("tracking", set(tracking, [4, 5], 6), (resizable.resize(12), set(tracking, new Uint8Array([9, 9]), 10)));
const outOfBounds = new Uint8Array(resizable, 4, 4);
resizable.resize(6);
print("out of bounds", attempt(set, outOfBounds, [1], 0), attempt(set, new Uint8Array(2), outOfBounds, 0));

// Shared buffers.
const sharedBytes = new Uint8Array(new SharedArrayBuffer(8));
print("shared", set(sharedBytes, [1, 2, 3], 1), set(sharedBytes, new Uint8Array([7, 8]), 0));
sharedBytes.set(sharedBytes.subarray(0, 4), 2);
print("shared overlap", show(sharedBytes), set(new Float32Array(new SharedArrayBuffer(8)), new Int8Array([-3, 4]), 0));

function fill(array, value, start, end) {
    return show(array.fill(value, start, end));
}
for (let i = 0; i < 300; ++i) fill(new Uint8Array(8), i, i & 3, 6);

print(
    "fill",
    fill(new Uint8Array(6), 7, 1, 4),
    fill(new Uint8Array(6), 7, -2),
    fill(new Uint8Array(6), 7, 4, -4),
    fill(new Uint8Array(4), 300, 0)
);
print(
    "fill kinds",
    fill(new Uint8ClampedArray(3), 300.5, 0),
    fill(new Int16Array(3), -1.9, 1),
    fill(new Float64Array(3), -0.5, 0, 2),
    fill(new Float16Array(2), 1 / 3, 0),
    fill(new Float32Array(3), NaN, 2)
);
print(
    "fill bigint",
    fill(new BigInt64Array(3), -5n, 1),
    fill(new BigUint64Array(2), -1n, 0),
    attempt(fill, new BigInt64Array(1), 1, 0)
);
print(
    "fill converts",
    fill(new Int8Array(3), "4", 0),
    fill(new Int8Array(3), { valueOf: () => 6 }, "1"),
    fill(new Int8Array(3), 2, 0, undefined),
    fill(new Int8Array(3), 2, 1.5, 2.5)
);
const fillResizable = new ArrayBuffer(8, { maxByteLength: 16 });
const fillTracking = new Uint8Array(fillResizable);
print(
    "fill resize",
    attempt(fill, fillTracking, { valueOf: () => (fillResizable.resize(3), 1) }, 0),
    attempt(fill, fillTracking, 2, 0, { valueOf: () => (fillResizable.resize(2), 8) })
);
const fillDetached = new Uint8Array(4);
print(
    "fill detach",
    attempt(fill, fillDetached, { valueOf: () => (fillDetached.buffer.transfer(), 1) }, 0),
    attempt(fill, fillDetached, 1, 0)
);
print(
    "fill shared",
    fill(new Int32Array(new SharedArrayBuffer(16)), -2, 1),
    fill(new Float64Array(new SharedArrayBuffer(16)), 0.25, 0)
);

const describe = array =>
    Object.getPrototypeOf(array).constructor.name +
    "[" +
    array.length +
    "," +
    array.byteOffset +
    "," +
    show(array) +
    "]";
function subarray(array, begin, end) {
    return describe(array.subarray(begin, end));
}
const base = new Int16Array([1, 2, 3, 4, 5, 6]);
for (let i = 0; i < 300; ++i) subarray(base, i & 3, 5);

print(
    "subarray",
    subarray(base, 1, 4),
    subarray(base, -2),
    subarray(base, 4, 2),
    subarray(base, 0, undefined),
    subarray(base, "1", 2.5)
);
const subResizable = new ArrayBuffer(8, { maxByteLength: 16 });
const subTracking = new Uint8Array(subResizable, 2);
print(
    "subarray tracking",
    subarray(subTracking, 1),
    (subResizable.resize(12), subarray(subTracking, 1)),
    subarray(subTracking, 1, 3)
);
const subOutOfBounds = new Uint8Array(subResizable, 8, 4);
subResizable.resize(9);
print("subarray out of bounds", attempt(subarray, subOutOfBounds, 0), attempt(subarray, subTracking, 0));
class Subclass extends Int16Array {}
print("subarray subclass", subarray(new Subclass(4), 1, 3));
const ownConstructor = new Int16Array(4);
ownConstructor.constructor = Uint8Array;
print("own constructor", attempt(subarray, ownConstructor, 1));
const speciesTarget = new Int16Array(4);
speciesTarget.constructor = { [Symbol.species]: Float64Array };
print("species", attempt(subarray, speciesTarget, 1, 3));
const originalSpecies = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Int16Array), Symbol.species);
Object.defineProperty(Int16Array, Symbol.species, { value: Uint16Array, configurable: true });
print("replaced species", subarray(base, 1, 3));
delete Int16Array[Symbol.species];
Object.defineProperty(Object.getPrototypeOf(Int16Array), Symbol.species, { get: () => Int32Array, configurable: true });
print("replaced species getter", attempt(subarray, base, 1, 3), attempt(subarray, base, 2, 4));
Object.defineProperty(Object.getPrototypeOf(Int16Array), Symbol.species, originalSpecies);
print("restored species", subarray(base, 1, 3));

function isView(value) {
    return ArrayBuffer.isView(value);
}
function isViewNoArgument() {
    return ArrayBuffer.isView();
}
for (let i = 0; i < 300; ++i) isView(i & 1 ? base : {});
print(
    "isView",
    [base, new DataView(new ArrayBuffer(1)), new ArrayBuffer(1), {}, 1, null, new Proxy(base, {})]
        .map(isView)
        .join(","),
    isViewNoArgument()
);

function getters(array) {
    return [array.buffer.byteLength, array[Symbol.toStringTag]].join(":");
}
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
for (let i = 0; i < 300; ++i) getters(new kinds[i % kinds.length](2));
print("getters", kinds.map(kind => getters(new kind(2))).join(" "));
const detachedArray = new Uint8Array(4);
detachedArray.buffer.transfer();
print("getters detached", getters(detachedArray));
const tagGetter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Int8Array.prototype), Symbol.toStringTag).get;
function tagOf(value) {
    return tagGetter.call(value);
}
for (let i = 0; i < 300; ++i) tagOf(base);
print("tag of others", [base, {}, 1, new DataView(new ArrayBuffer(1))].map(tagOf).join(","));

function sharedLength(buffer) {
    return buffer.byteLength;
}
for (let i = 0; i < 300; ++i) sharedLength(new SharedArrayBuffer(i & 7));
const growable = new SharedArrayBuffer(4, { maxByteLength: 8 });
print(
    "shared byteLength",
    sharedLength(new SharedArrayBuffer(5)),
    sharedLength(growable),
    (growable.grow(6), sharedLength(growable))
);
const byteLengthGetter = Object.getOwnPropertyDescriptor(SharedArrayBuffer.prototype, "byteLength").get;
function sharedLengthOf(value) {
    return byteLengthGetter.call(value);
}
for (let i = 0; i < 300; ++i) sharedLengthOf(new SharedArrayBuffer(2));
print(
    "shared byteLength of others",
    attempt(sharedLengthOf, new ArrayBuffer(2)),
    attempt(sharedLengthOf, {}),
    sharedLengthOf(new SharedArrayBuffer(3))
);

function makeBuffer(length) {
    const buffer = new ArrayBuffer(length);
    return [
        buffer.byteLength,
        buffer.resizable,
        show(new Uint8Array(buffer).subarray(0, 4)),
        Object.getPrototypeOf(buffer) === ArrayBuffer.prototype,
    ].join(":");
}
function makeShared(length) {
    const buffer = new SharedArrayBuffer(length);
    return [
        buffer.byteLength,
        buffer.growable,
        show(new Uint8Array(buffer).subarray(0, 4)),
        Object.getPrototypeOf(buffer) === SharedArrayBuffer.prototype,
    ].join(":");
}
function makeWithOptions(length, options) {
    return new ArrayBuffer(length, options).maxByteLength;
}
for (let i = 0; i < 300; ++i) {
    makeBuffer(i & 15);
    makeShared(i & 15);
    makeWithOptions(i & 7, { maxByteLength: 8 });
}
print("buffers", makeBuffer(0), makeBuffer(5), makeShared(0), makeShared(7));
print(
    "buffer lengths",
    attempt(makeBuffer, -1),
    attempt(makeBuffer, 65536),
    attempt(makeShared, -1),
    attempt(makeBuffer, 2 ** 53),
    attempt(makeBuffer, "3"),
    attempt(makeBuffer, 2.5)
);
print(
    "buffer options",
    makeWithOptions(4, { maxByteLength: 8 }),
    makeWithOptions(4, undefined),
    attempt(makeWithOptions, 9, { maxByteLength: 8 })
);
const originalPrototype = Object.getOwnPropertyDescriptor(ArrayBuffer, "prototype");
print("buffer prototype is fixed", originalPrototype.writable, originalPrototype.configurable);
class MyBuffer extends ArrayBuffer {}
function construct(constructor, length) {
    const buffer = new constructor(length);
    return Object.getPrototypeOf(buffer).constructor.name + ":" + buffer.byteLength;
}
for (let i = 0; i < 300; ++i) construct(ArrayBuffer, 4);
print("construct", construct(ArrayBuffer, 3), construct(MyBuffer, 3), construct(SharedArrayBuffer, 3));

// The helpers take these calls without declining.
function expectFastPaths(name, f, makeArgumentLists) {
    jit.prepare(f);
    for (const args of makeArgumentLists()) f(...args);
    jit.compile(f);
    const discards = jit.discardCount(f);
    const judged = jit.isCompiled(f) || discards === 0;
    const declined = [];
    for (const args of makeArgumentLists()) {
        const declines = jit.helperDeclineCount();
        const exits = jit.exitCount(f);
        f(...args);
        if (
            jit.enabled &&
            !jit.forcesExits &&
            judged &&
            jit.discardCount(f) === discards &&
            (!jit.isCompiled(f) || jit.exitCount(f) !== exits || jit.helperDeclineCount() !== declines)
        )
            declined.push(name + "(" + args.map(String).join(", ") + ")");
    }
    print(name, declined.length === 0 ? "fast" : "declined for " + declined.join(" | "));
}
const fastSet = (target, source, offset) => target.set(source, offset);
expectFastPaths("set", fastSet, () => [
    [new Uint8Array(8), new Uint8Array(4), 1],
    [new Float64Array(8), new Int8Array(4), 4],
    [new Uint8ClampedArray(8), [1, 2.5, "3", -4], 0],
    [new Float32Array(new ArrayBuffer(8, { maxByteLength: 16 })), [1, 2], 0],
]);

// A target too short for the source throws the RangeError before any element of the source is read, and the helper
// declines that call to the builtin.
const reads = [];
const longSource = new Array(100000).fill(1);
longSource.push({
    valueOf() {
        reads.push("valueOf");
        return 2;
    },
});
const setTooShort = (target, source) => target.set(source);
jit.prepare(setTooShort);
for (let i = 0; i < 10; ++i) attempt(setTooShort, new Uint8Array(0), longSource);
const tooShortCompiled = jit.compile(setTooShort);
const tooShortDiscards = jit.discardCount(setTooShort);
const tooShortDeclines = jit.helperDeclineCount();
const tooShortResults = [];
for (let i = 0; i < 4; ++i) tooShortResults.push(attempt(setTooShort, new Uint8Array(i), longSource));
const trackingTooShort = new Uint8Array(new ArrayBuffer(2, { maxByteLength: 8 }));
tooShortResults.push(attempt(setTooShort, trackingTooShort, longSource));
const tooShortDeclined = jit.helperDeclineCount() - tooShortDeclines;
print(
    "too short",
    tooShortResults.join(","),
    reads.length,
    !jit.enabled ||
        jit.forcesExits ||
        (tooShortCompiled && (jit.discardCount(setTooShort) !== tooShortDiscards || tooShortDeclined === 5))
);

const fastFill = (array, value, start, end) => array.fill(value, start, end);
expectFastPaths("fill", fastFill, () => [
    [new Uint8Array(8), 3, 1, 5],
    [new Float64Array(8), 0.5, -3, undefined],
    [new BigInt64Array(4), 7n, 0, -1],
]);
const fastSubarray = (array, begin, end) => array.subarray(begin, end);
expectFastPaths("subarray", fastSubarray, () => [
    [new Int16Array(8), 1, 5],
    [new Int16Array(8), -3, undefined],
]);
const fastBuffer = length => new ArrayBuffer(length);
expectFastPaths("new ArrayBuffer", fastBuffer, () => [[0], [5], [64]]);
const fastShared = length => new SharedArrayBuffer(length);
expectFastPaths("new SharedArrayBuffer", fastShared, () => [[0], [5], [64]]);
