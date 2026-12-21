// Compiled code runs builtins of arrays inline or without a native frame
// for the arrays and arguments they handle without running code. Their
// results must be those of the builtins for every array and argument, and
// a replaced builtin or another callee runs instead.

// Prints the values in lines short enough for the shell to print whole.
function print(label, values) {
    for (let i = 0; i < values.length; i += 16)
        console.log(
            label,
            values
                .slice(i, i + 16)
                .map(String)
                .join()
        );
}

// A subclass makes the Array constructor a prototype, which gives it a new
// shape. It comes first, so that the code that calls Array.of below gets
// compiled for that shape and meets the replaced Array.of at its callee
// check.
class Subclass extends Array {}

// Each replacement at the end of the file meets a function of its own
// that calls only that builtin, so that a replacement discards no code that
// another part runs. They run here so that they are compiled by then.
function atReplaced(array, index) {
    return array.at(index);
}

function includesReplaced(array, value) {
    return array.includes(value);
}

function indexOfReplaced(array, value) {
    return array.indexOf(value);
}

function joinReplaced(array) {
    return array.join();
}

function joinWithReplaced(array, separator) {
    return array.join(separator);
}

function unshiftReplaced(array, item) {
    return array.unshift(item);
}

function arrayOfReplaced(value) {
    return Array.of(value);
}

function sortReplaced(array) {
    return array.sort();
}

for (let i = 0; i < 1000; ++i) {
    atReplaced([1, 2], i & 1);
    includesReplaced([1, 2], i & 1);
    indexOfReplaced([1, 2], i & 1);
    joinReplaced([1, i]);
    joinWithReplaced([1, i], "/");
    unshiftReplaced([1, 2], i);
    arrayOfReplaced(i);
    sortReplaced(["b", "a"]);
}

function atOf(array, index) {
    return array.at(index);
}

const atIndices = [0, 1, 2, 3, 4, 5, -1, -2, -4, -5, -6, 1.5, -0.5, "1", null, undefined, Infinity, -Infinity, NaN];

function holey() {
    const array = [10, , 30];
    array[4] = 50;
    return array;
}

function sparse() {
    const array = [];
    array.length = 4;
    return array;
}

const withGetter = [1, 2, 3];
Object.defineProperty(withGetter, 1, { get: () => "getter" });

const arrayLike = { length: 3, 0: "a", 1: "b", 2: "c" };

function arraysForAt() {
    return [[10, 20, 30, 40], [1.5, -0, NaN], ["a", "b"], [], holey(), sparse(), withGetter, [{ x: 1 }, [2]]];
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 152; ++i) {
        const arrays = arraysForAt();
        const array = arrays[i % arrays.length];
        const index = atIndices[i % atIndices.length];
        const value = atOf(array, index);
        results.push(Object.is(value, -0) ? "-0" : typeof value === "object" && value ? JSON.stringify(value) : value);
    }
    print("at", results);
}

// An index whose conversion runs code.
let conversions = 0;
const index = {
    valueOf() {
        ++conversions;
        return -1;
    },
};
print("at converted", [atOf([5, 6, 7], index), conversions]);

// Arrays that the index conversion changes.
const shrinking = [1, 2, 3, 4];
print("at shrunk", [
    atOf(shrinking, {
        valueOf() {
            shrinking.length = 1;
            return 2;
        },
    }),
]);

// Other receivers and callees.
print("at others", [
    Array.prototype.at.call(arrayLike, -1),
    Array.prototype.at.call("abc", 1),
    atOf(new Uint8Array([7, 8]), -1),
    atOf("xyz", 0),
]);

// Long arrays.
const long = [];
for (let i = 0; i < 500; ++i) long.push(i * 2);
let sum = 0;
for (let i = -500; i < 500; ++i) sum += atOf(long, i);
print("at long", [sum, atOf(long, 500), atOf(long, -501)]);

// Code that ran hot with int32 elements and indices only meets other
// element kinds, holes, indices and receivers after it got compiled.
function atWarmedUp(array, index) {
    return array.at(index);
}
for (let i = 0; i < 30; ++i) atWarmedUp([1, 2, 3], (i % 6) - 3);
const changedKinds = [];
for (let round = 0; round < 3; ++round) {
    const packed = [1, 2, 3];
    packed[1] = 2.5;
    changedKinds.push(atWarmedUp(packed, 1), atWarmedUp([0.5, 1.5], -1));
    packed[1] = { x: round };
    changedKinds.push(JSON.stringify(atWarmedUp(packed, -2)), atWarmedUp(["a", "b"], 0));
    delete packed[1];
    changedKinds.push(atWarmedUp(packed, 1), atWarmedUp(packed, 2), atWarmedUp(holey(), 4));
    changedKinds.push(atWarmedUp([1, 2, 3], 1.5), atWarmedUp([1, 2, 3], "2"), atWarmedUp([1, 2, 3], 2 ** 31));
    changedKinds.push(atWarmedUp("xyz", -1), atWarmedUp(new Int16Array([7, 8]), 1), atWarmedUp([1, 2, 3], -1));
}
print("at changed kinds", changedKinds);

// Array.prototype.includes and indexOf search simple packed arrays
// without a native frame.
function includesOf(array, value) {
    return array.includes(value);
}

function includesFrom(array, value, from) {
    return array.includes(value, from);
}

function indexOfOf(array, value) {
    return array.indexOf(value);
}

function indexOfFrom(array, value, from) {
    return array.indexOf(value, from);
}

const shared = { shared: true };
const searchValues = [1, 2, -0, 0, NaN, "b", "bb", undefined, null, true, 2n, shared, 1.5, 4];
const fromIndices = [0, 1, 2, -1, -3, -100, 100, 1.5, -0.5, "1", undefined, Infinity, -Infinity];

function arraysForSearch() {
    return [
        [1, 2, 3, 2, 1],
        [0, -0, NaN, 1.5],
        ["a", "b", "b" + "b", "c"],
        [undefined, null, true, 2n, shared],
        [],
        holey(),
        sparse(),
        withGetter,
    ];
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 104; ++i) {
        const arrays = arraysForSearch();
        const array = arrays[i % arrays.length];
        const value = searchValues[i % searchValues.length];
        const from = fromIndices[i % fromIndices.length];
        results.push(
            includesOf(array, value),
            includesFrom(array, value, from),
            indexOfOf(array, value),
            indexOfFrom(array, value, from)
        );
    }
    print("search", results);
}

// Other receivers and callees.
print("search others", [
    Array.prototype.includes.call(arrayLike, "c"),
    Array.prototype.indexOf.call(arrayLike, "c"),
    includesOf("abc", "b"),
    indexOfOf("abc", "c"),
    includesOf(new Uint8Array([7, 8]), 8),
    indexOfOf(new Uint8Array([7, 8]), 8),
]);

// A fromIndex whose conversion changes the array.
const changing = [1, 2, 3];
print("search converted", [
    indexOfFrom(changing, 4, {
        valueOf() {
            changing.push(4);
            return 0;
        },
    }),
    includesFrom(changing, 5, {
        valueOf() {
            changing.push(5);
            return 0;
        },
    }),
    changing.length,
]);

// Long arrays.
let found = 0;
for (let i = 0; i < 1000; i += 7) found += indexOfOf(long, i) + (includesOf(long, i) ? 1 : 0);
print("search long", [found, indexOfFrom(long, 10, -500), includesFrom(long, 998, -1)]);

// Array.prototype.join joins simple packed arrays of strings, numbers,
// booleans, undefined and null without a native frame.
function joinOf(array) {
    return array.join();
}

function joinWith(array, separator) {
    return array.join(separator);
}

const separators = [undefined, "", "-", ", ", "\u00e9", 1, null, { toString: () => "+" }];

function arraysForJoin() {
    return [
        ["a", "bc", "d" + "ef"],
        [1, -0, 1.5, NaN, -Infinity, 1e21, 2 ** 31],
        [true, false, undefined, null, "x"],
        [],
        ["\u00e9t\u00e9", "\ud83d\ude00"],
        holey(),
        sparse(),
        withGetter,
        [{ toString: () => "object" }, [1, [2, 3]], 2n],
    ];
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 90; ++i) {
        const arrays = arraysForJoin();
        const array = arrays[i % arrays.length];
        results.push(joinOf(array), joinWith(array, separators[i % separators.length]));
    }
    print("join", results);
}

// A join of an array whose join runs gives the empty string.
const cyclic = [1, 2];
cyclic.push(cyclic);
const outer = ["start"];
outer.push({ toString: () => joinOf(outer) + "|" + joinWith(outer, "-") });
print("join cyclic", [joinOf(cyclic), joinWith(cyclic, "/"), joinOf(outer)]);

// Symbols throw.
try {
    joinOf([1, Symbol("s")]);
} catch (error) {
    print("join symbol", [error.name]);
}

print("join others", [Array.prototype.join.call(arrayLike, "+"), joinWith(new Uint8Array([7, 8]), ";")]);

// Long arrays.
print("join long", [joinOf(long).length, joinWith(long, "--").length, joinWith(long, "").slice(-12)]);

// Array.prototype.unshift of one item moves the elements of simple packed
// arrays without a native frame.
function unshiftOne(array, item) {
    return [array.unshift(item), array.join("|")];
}

function unshiftTwo(array, item) {
    return [array.unshift(item, item), array.join("|")];
}

function arraysForUnshift() {
    const frozen = Object.freeze([1, 2]);
    const sealed = Object.seal([1, 2]);
    const fixedLength = [1, 2];
    Object.defineProperty(fixedLength, "length", { writable: false });
    return [[1, 2, 3], [], ["a"], holey(), sparse(), withGetter.slice(), frozen, sealed, fixedLength];
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 72; ++i) {
        const arrays = arraysForUnshift();
        const array = arrays[i % arrays.length];
        try {
            results.push(...(i & 1 ? unshiftTwo(array, i) : unshiftOne(array, i)));
        } catch (error) {
            results.push(error.name);
        }
    }
    print("unshift", results);
}

print("unshift others", [Array.prototype.unshift.call(arrayLike, "z"), arrayLike[0], arrayLike.length]);

// Long arrays grow their elements.
const growing = [];
for (let i = 0; i < 300; ++i) unshiftOne(growing, i);
print("unshift long", [growing.length, growing[0], growing[299], growing.indexOf(100)]);

// Iterators part-way through an array, and loops over it, see the moved
// elements. Arrays that are proxies or inherit from other arrays, and
// arrays frozen after the code ran on them, take the builtin.
const unshiftSeen = [];
for (let round = 0; round < 3; ++round) {
    const array = [1, 2, 3, 4];
    const iterator = array.values();
    iterator.next();
    iterator.next();
    unshiftSeen.push(unshiftOne(array, "x").join(" "), [...iterator].join(" "));
}
function unshiftWhileLooping(array) {
    const seen = [];
    for (const value of array) {
        seen.push(value);
        if (seen.length < 4) unshiftOne(array, "u" + seen.length);
        if (seen.length > 12) break;
    }
    return seen.join(" ");
}
for (let i = 0; i < 100; ++i) unshiftWhileLooping([1, 2]);
unshiftSeen.push(unshiftWhileLooping([1, 2, 3]));
const frozenLater = [1, 2];
unshiftOne(frozenLater, 0);
Object.freeze(frozenLater);
for (const array of [
    new Proxy([1, 2], {}),
    Object.setPrototypeOf([1, 2], [9, 9, 9]),
    Object.preventExtensions([1, 2]),
    frozenLater,
]) {
    try {
        unshiftSeen.push(unshiftOne(array, "y").join(" "));
    } catch (error) {
        unshiftSeen.push(error.name);
    }
    unshiftSeen.push(array.length, String(array[0]), String(array[2]));
}
const unshiftedSelf = [1];
for (let i = 0; i < 3; ++i) unshiftOne(unshiftedSelf, unshiftedSelf);
unshiftSeen.push(unshiftedSelf.length, unshiftedSelf[0] === unshiftedSelf);
print("unshift moved", unshiftSeen);

// Array.of on the Array constructor makes what an array literal makes.
function arrayOf0() {
    return Array.of();
}

function arrayOf1(value) {
    return Array.of(value);
}

function arrayOf3(value) {
    return Array.of(value, value + 1, [value]);
}

function arrayOfOn(constructor, value) {
    return Array.of.call(constructor, value, value);
}

function describe(array) {
    return [
        Array.isArray(array),
        Object.getPrototypeOf(array) === Array.prototype,
        array.length,
        JSON.stringify(array),
    ].join(" ");
}

function NotArray(length) {
    this.made = length;
}

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 30; ++i) {
        results.push(describe(arrayOf0()), describe(arrayOf1(i)), describe(arrayOf3(i)));
        const constructors = [Array, Subclass, NotArray, undefined, {}];
        const made = arrayOfOn(constructors[i % constructors.length], i);
        results.push(made instanceof Subclass, made instanceof NotArray, made.made, made.length, made[1]);
    }
    print("of", results);
}

// Code that ran hot making arrays of int32 values makes arrays of other
// kinds after it got compiled, which take other elements later.
function arrayOfWarmedUp(value) {
    return Array.of(value, value);
}
for (let i = 0; i < 30; ++i) arrayOfWarmedUp(i);
const changedOfs = [];
for (const value of [1.5, -0, "s", null, undefined, { x: 1 }, 2 ** 31, 7]) {
    const array = arrayOfWarmedUp(value);
    changedOfs.push(describe(array), Object.is(array[0], -0));
    array.push(0.5);
    array[0] = "first";
    array[5] = 5;
    changedOfs.push(describe(array), 3 in array);
}
print("of changed kinds", changedOfs);

// Array.prototype.sort without a comparator sorts simple packed arrays of
// strings in place.
function sortOf(array) {
    return array.sort();
}

function sortWith(array, comparator) {
    return array.sort(comparator);
}

function arraysForSort() {
    return [
        ["pear", "fig", "apple", "Fig", "", "\u00e9", "\ud83d\ude00", "\uffff", "fig" + "s", "fig"],
        [10, 9, 1, -1, -0, 0, 2.5, NaN, Infinity, 1e21, 100],
        [true, false, null, undefined, "null", "true", 3n, -2n, undefined],
        [],
        ["only"],
        holey(),
        sparse(),
        withGetter.slice(),
        [{ toString: () => "b" }, "a", "c"],
    ];
}

const comparators = [(a, b) => a - b, (a, b) => String(b).localeCompare(String(a)), () => 0, undefined];

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 48; ++i) {
        const arrays = arraysForSort();
        const array = arrays[i % arrays.length];
        try {
            const sorted = i & 1 ? sortWith(array, comparators[(i >> 1) % comparators.length]) : sortOf(array);
            results.push(
                sorted === array,
                sorted.map(value => (Object.is(value, -0) ? "-0" : String(value))).join(" ")
            );
        } catch (error) {
            results.push(error.name);
        }
    }
    print("sort", results);
}

// Stability, with objects that compare equal.
const records = [];
for (let i = 0; i < 300; ++i) records.push(String.fromCharCode(97 + ((i * 7) % 26)));
const sortedRecords = sortOf(records.slice());
print("sort stable", [sortedRecords.join("").slice(0, 40), sortedRecords.length]);

// Symbols throw, and frozen arrays cannot be written.
for (const array of [[Symbol(), 1], Object.freeze(["b", "a"])]) {
    try {
        sortOf(array);
        print("sort throws", ["no"]);
    } catch (error) {
        print("sort throws", [error.name]);
    }
}

// Long arrays.
const longStrings = [];
for (let i = 0; i < 300; ++i) longStrings.push("s" + ((i * 7919) % 300));
const longSorted = sortOf(longStrings);
print("sort long", [longSorted[0], longSorted[1], longSorted[299], sortOf(long.slice())[1]]);

// The parts above run while the builtins are the realm's and its arrays
// inherit no elements, which the fast paths need. The parts below change
// that for the rest of the file.

// Holes and new elements read the prototype chain. The code compiled for
// the parts above meets these arrays and must not take a fast path that
// misses the prototype elements. Once Array.prototype had an element, its
// length stays above 0, so the fast paths that need a prototype chain
// without elements decline for the rest of the file.
Array.prototype[1] = "from the prototype";
print("at holes", [atOf(holey(), 1), atOf(holey(), -4), atOf(sparse(), 1), atOf(sparse(), 9)]);
delete Array.prototype[1];

// Holes read the prototype chain.
Array.prototype[1] = 30;
print("search holes", [
    includesOf(holey(), 30),
    indexOfOf(holey(), 30),
    includesOf(sparse(), 30),
    indexOfOf(sparse(), 30),
    includesOf(holey(), undefined),
    indexOfOf(sparse(), undefined),
]);
delete Array.prototype[1];

// Holes read the prototype chain.
Array.prototype[1] = "inherited";
print("join holes", [joinOf(holey()), joinWith(sparse(), "/")]);
delete Array.prototype[1];

// New elements run setters of the prototype chain.
let setterCalls = 0;
Object.defineProperty(Array.prototype, 3, {
    set(value) {
        ++setterCalls;
    },
    configurable: true,
});
print("unshift setters", [...unshiftOne([1, 2, 3], 0), setterCalls]);
delete Array.prototype[3];

// Replaced builtins run instead, and the restored builtins run again.
const original = Array.prototype.at;
Array.prototype.at = function (index) {
    return "replaced " + index;
};
print("at replaced", [atReplaced([1, 2], 0), atReplaced([1, 2], -1)]);
Array.prototype.at = original;
print("at restored", [atReplaced([1, 2], 0), atReplaced([1, 2], -1)]);

const originalIncludes = Array.prototype.includes;
const originalIndexOf = Array.prototype.indexOf;
Array.prototype.includes = value => "replaced includes " + value;
Array.prototype.indexOf = value => "replaced indexOf " + value;
print("search replaced", [includesReplaced([1], 1), indexOfReplaced([1], 1)]);
Array.prototype.includes = originalIncludes;
Array.prototype.indexOf = originalIndexOf;
print("search restored", [includesReplaced([1], 1), indexOfReplaced([1], 1)]);

const originalJoin = Array.prototype.join;
Array.prototype.join = separator => "replaced " + separator;
const replacedJoins = [joinReplaced([1]), joinWithReplaced([1], "/")];
Array.prototype.join = originalJoin;
print("join replaced", replacedJoins);
print("join restored", [joinReplaced([1]), joinWithReplaced([1], "/")]);

const originalUnshift = Array.prototype.unshift;
Array.prototype.unshift = item => "replaced " + item;
const replacedUnshifts = [unshiftReplaced([1], 2)];
Array.prototype.unshift = originalUnshift;
print("unshift replaced", replacedUnshifts);

const originalOf = Array.of;
Array.of = value => "replaced " + value;
const replacedOfs = [arrayOfReplaced(1)];
Array.of = originalOf;
print("of replaced", replacedOfs);

const originalSort = Array.prototype.sort;
Array.prototype.sort = () => "replaced";
const replacedSorts = [sortReplaced([2, 1])];
Array.prototype.sort = originalSort;
print("sort replaced", replacedSorts);
