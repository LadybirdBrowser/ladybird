// Compiled code constructs typed arrays of an int32 length (or of none) through a runtime helper without a native
// frame. The arrays must be those the constructors make, of every element kind, and lengths the constructors throw
// for, other arguments, subclasses and replaced constructors must behave as they do in the interpreter.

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

const describe = array =>
    Object.getPrototypeOf(array).constructor.name +
    "[" +
    array.length +
    "," +
    array.byteLength +
    "," +
    array.byteOffset +
    "," +
    Array.from(array.slice(0, 3)).join("/") +
    "]";

function attempt(f, ...args) {
    try {
        return describe(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

for (const kind of kinds) {
    const ofLength = length => new kind(length);
    const empty = () => new kind();
    for (let i = 0; i < 300; ++i) {
        ofLength(i & 7);
        empty();
    }
    const arguments_ = [0, 1, 5, 16, -1, 1.5, 2 ** 40, "3", null, undefined, [1, 2], new ArrayBuffer(16)];
    print(
        kind.name,
        attempt(empty),
        arguments_.map(argument => attempt(ofLength, argument)).join(" "),
        new kind(4).buffer.byteLength,
        new kind(4).buffer === new kind(4).buffer
    );
}

// The fresh arrays are writable and independent.
function fill(n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        const array = new Uint16Array(4);
        array[i & 3] = i;
        sum += array[0] + array[1] + array[2] + array[3] + array.length;
    }
    return sum;
}
print("fill", fill(2000));

// Subclasses and other constructors at a site that saw one typed array constructor.
class Bytes extends Uint8Array {}
function construct(constructor, length) {
    return new constructor(length);
}
for (let i = 0; i < 500; ++i) construct(Float32Array, 2);
print(
    "sites",
    attempt(construct, Float32Array, 3),
    attempt(construct, Bytes, 3),
    attempt(construct, Int8Array, 3),
    construct(Bytes, 2) instanceof Bytes
);

// A replaced global constructor is called instead.
function constructGlobal(length) {
    return new Uint8Array(length);
}
for (let i = 0; i < 500; ++i) constructGlobal(4);
const original = Uint8Array;
globalThis.Uint8Array = function (length) {
    return new Int16Array(length + 1);
};
print("replaced", attempt(constructGlobal, 4));
globalThis.Uint8Array = original;
print("restored", attempt(constructGlobal, 4));

// Typed array constructors called as functions throw, also where the call passes another constructor as the `this`
// value, at sites that only ever call them.
function callMember(o, n) {
    return o.T(n);
}
Int8Array.T = Uint8Array;
const plainCalls = [];
for (let i = 0; i < 50; ++i) plainCalls.push(attempt(callMember, Int8Array, 4));
function callPlain(n) {
    return Uint8Array(n);
}
for (let i = 0; i < 50; ++i) plainCalls.push(attempt(callPlain, 4));
function applyWithThis(n) {
    return Reflect.apply(Uint8Array, Int8Array, [n]);
}
for (let i = 0; i < 50; ++i) plainCalls.push(attempt(applyWithThis, 4));
print("plain calls", plainCalls.join(" "));

// Int32 lengths whose buffers would be longer than the largest buffer throw a RangeError.
function constructLong(kind, length) {
    return new kind(length);
}
for (let i = 0; i < 500; ++i) constructLong(Float64Array, 2);
print(
    "too long",
    attempt(constructLong, Float64Array, 2 ** 29 + 1),
    attempt(constructLong, Float64Array, 2 ** 31 - 1),
    attempt(constructLong, Float64Array, 3)
);
