// Compiled code makes the iterators of Map.prototype.entries, keys and values, Set.prototype.values and entries,
// Array.prototype.entries, keys and values, and %TypedArray%.prototype.entries, keys and values through runtime helpers,
// without a native frame. What the calls give must be the interpreter's for receivers of every kind, for typed arrays
// out of bounds, for subclasses, and when the methods are called through other names.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    if (typeof value === "object" && value !== null) return Object.prototype.toString.call(value);
    return String(value);
};

function call(f, ...args) {
    try {
        const iterator = f(...args);
        return show(iterator) + " " + show([...iterator]);
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += call(f, warmUp(i)).length;
    return (...args) => console.log(name, sum, call(f, ...args));
}

const map = new Map([
    [1, "a"],
    [2, "b"],
]);
const set = new Set(["x", "y"]);
const array = [3, , 5];
const typed = new Int16Array([7, 8]);

const mapEntries = check(
    "map entries",
    object => object.entries(),
    () => map
);
const mapKeys = check(
    "map keys",
    object => object.keys(),
    () => map
);
const mapValues = check(
    "map values",
    object => object.values(),
    () => map
);
const mapIterator = check(
    "map @@iterator",
    object => object[Symbol.iterator](),
    () => map
);
const setValues = check(
    "set values",
    object => object.values(),
    () => set
);
const setKeys = check(
    "set keys",
    object => object.keys(),
    () => set
);
const setEntries = check(
    "set entries",
    object => object.entries(),
    () => set
);
const arrayEntries = check(
    "array entries",
    object => object.entries(),
    () => array
);
const arrayKeys = check(
    "array keys",
    object => object.keys(),
    () => array
);
const arrayValues = check(
    "array values",
    object => object.values(),
    () => array
);
const typedEntries = check(
    "typed entries",
    object => object.entries(),
    () => typed
);
const typedKeys = check(
    "typed keys",
    object => object.keys(),
    () => typed
);
const typedValues = check(
    "typed values",
    object => object.values(),
    () => typed
);

class MyMap extends Map {}
class MySet extends Set {}
for (const f of [mapEntries, mapKeys, mapValues, mapIterator]) {
    f(new Map());
    f(new MyMap([[0, 0]]));
    f(Object.create(Map.prototype));
    f(new Set([1]));
}
for (const f of [setValues, setKeys, setEntries]) {
    f(new Set());
    f(new MySet([0]));
    f(Object.create(Set.prototype));
}

// The array methods convert primitives to objects and iterate any array-like object.
for (const f of [arrayEntries, arrayKeys, arrayValues]) {
    f([]);
    f({
        length: 2,
        0: "p",
        1: "q",
        entries: Array.prototype.entries,
        keys: Array.prototype.keys,
        values: Array.prototype.values,
    });
    f(Object.assign(Object.create(Array.prototype), { length: 1, 0: "r" }));
    f(new Uint8Array([9]));
}
const primitive = (method, receiver) => () => method.call(receiver);
console.log(call(primitive(Array.prototype.values, "ab")), call(primitive(Array.prototype.keys, 5)));
console.log(call(primitive(Array.prototype.entries, null)), call(primitive(Array.prototype.values, undefined)));

// Typed arrays out of bounds make the builtins throw.
for (const f of [typedEntries, typedKeys, typedValues]) {
    const detached = new Float64Array([1, 2]);
    detached.buffer.transfer();
    f(detached);
    const buffer = new ArrayBuffer(8, { maxByteLength: 16 });
    const tracking = new Uint8Array(buffer, 4);
    buffer.resize(2);
    f(tracking);
    buffer.resize(12);
    f(tracking);
    f(new BigInt64Array([5n]));
    f([1, 2]);
    f({ entries: () => 1, keys: () => 2, values: () => 3 });
}

// The same functions under other names, and replaced methods.
console.log(
    call(() => Map.prototype[Symbol.iterator].call(map)),
    call(() => Set.prototype[Symbol.iterator].call(set))
);
const original = Map.prototype.keys;
Map.prototype.keys = function () {
    return [42].values();
};
mapKeys(map);
Map.prototype.keys = original;
mapKeys(map);

// An iterator made in compiled code steps like any other, also while its collection changes.
function drain(collection) {
    const seen = [];
    for (const value of collection.values()) {
        if (seen.length < 4) collection.add?.(seen.length + 10);
        seen.push(value);
    }
    return seen;
}
let total = 0;
for (let i = 0; i < 500; ++i) total += drain(new Set([i])).length + drain([i, i]).length;
console.log("drained", total, show(drain(new Set(["s"]))));
