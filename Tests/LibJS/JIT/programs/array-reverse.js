// Compiled code reverses simple packed arrays in place for Array.prototype.reverse without a native frame, and calls
// the builtin for everything else. What it gives must be the interpreter's for arrays of every kind, also when the
// kinds change in compiled code, for calls through call(), and when the builtin is replaced.

function show(value) {
    // NB: Without arrays of its own, which setters of Array.prototype would see.
    if (Array.isArray(value)) {
        let text = "[";
        for (let i = 0; i < value.length; ++i) text += (i ? "," : "") + (i in value ? String(value[i]) : "hole");
        return text + "]";
    }
    if (typeof value === "object" && value !== null) return Object.prototype.toString.call(value);
    return String(value);
}

function attempt(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function reverse(array) {
    return array.reverse();
}

function reverseTwiceAndRead(array) {
    const result = array.reverse();
    const first = array[0];
    array.reverse();
    return [result === array, first, array[0], array.length];
}

function reverseThroughCall(receiver) {
    return Array.prototype.reverse.call(receiver);
}

// Packed arrays of one kind, and then of others.
let total = 0;
for (let i = 0; i < 1000; ++i) total += reverse([i, 1, 2])[0];
print("int32", total);
const packed = [[], [1], [1, 2], [1.5, "a", null, undefined, true, {}], ["a", "b", "c", "d", "e"]];
for (let i = 0; i < 1000; ++i) reverseTwiceAndRead(packed[i % packed.length]);
print("packed", packed.map(show));
print("reverse twice", reverseTwiceAndRead([1, 2, 3]), reverseTwiceAndRead([]));

const long = [];
for (let i = 0; i < 300; ++i) long.push(i);
reverse(long);
print("long", long[0], long[150], long[299], long.length);

// Arrays the builtin takes its steps for.
function arraysForReverse() {
    const frozen = Object.freeze([1, 2, 3]);
    const sealed = Object.seal([1, 2, 3]);
    const nonExtensible = Object.preventExtensions([1, 2, 3]);
    const fixedLength = [1, 2, 3];
    Object.defineProperty(fixedLength, "length", { writable: false });
    const withGetter = [1, 2, 3];
    Object.defineProperty(withGetter, 1, { get: () => "getter", configurable: true });
    const readOnly = [1, 2, 3];
    Object.defineProperty(readOnly, 0, { value: 1, writable: false, configurable: true });
    const holey = [1, , 3, , 5];
    const sparse = [1, 2];
    sparse[10] = 3;
    const target = [1, 2, 3];
    new Proxy(target, {});
    class MyArray extends Array {}
    const subclassed = MyArray.of(1, 2, 3);
    return [frozen, sealed, nonExtensible, fixedLength, withGetter, readOnly, holey, sparse, target, subclassed];
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 40; ++i) {
        const arrays = arraysForReverse();
        results.push(attempt(reverse, arrays[i % arrays.length]));
    }
    print(
        "others",
        results.slice(0, 10),
        results.every((result, i) => result === results[i % 10])
    );
}
print("sparse", reverse(arraysForReverse()[7]).length);

// Values that are no arrays, through call() and as receivers.
const arrayLike = { 0: "a", 1: "b", 2: "c", length: 3 };
const proxied = new Proxy([1, 2, 3], {
    set(target, key, value) {
        target[key] = value;
        return true;
    },
});
const receivers = [[1, 2, 3], arrayLike, "abc", 42, null, undefined, proxied, new Uint8Array([1, 2, 3]), [4, , 6]];
for (let i = 0; i < 1000; ++i) attempt(reverseThroughCall, [i, 2, 3]);
print(
    "through call",
    receivers.map(receiver => attempt(reverseThroughCall, receiver))
);
print("array like", arrayLike[0], arrayLike[2]);
print("proxied", show(proxied));
const withReverse = { reverse: () => "own reverse" };
print("own method", attempt(reverse, withReverse));

// Setters of the prototype chain see the Sets of holey arrays.
let setterCalls = 0;
Object.defineProperty(Array.prototype, 1, {
    set(value) {
        ++setterCalls;
    },
    configurable: true,
});
print("prototype setter", attempt(reverse, [1, , 3, 4]), attempt(reverse, [1, 2, 3, 4]), setterCalls);
delete Array.prototype[1];

// A replaced builtin is called instead.
function reverseReplaced(array) {
    return array.reverse();
}
for (let i = 0; i < 1000; ++i) reverseReplaced([1, 2]);
const originalReverse = Array.prototype.reverse;
Array.prototype.reverse = function () {
    return "replaced " + this.length;
};
const replaced = reverseReplaced([1, 2, 3]);
Array.prototype.reverse = originalReverse;
print("replaced", replaced, show(reverseReplaced([1, 2, 3])));
