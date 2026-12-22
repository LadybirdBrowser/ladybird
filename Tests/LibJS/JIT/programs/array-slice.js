// Compiled code calls Array.prototype.slice through a runtime helper for simple packed arrays. Its results must be the
// interpreter's for every receiver, start and end: holey arrays, subclasses, arrays with own constructors, array-likes,
// proxies, primitives and bounds that convert take the slow path. Replacing the species of arrays comes last, since
// the realm stops knowing it for good.

const show = value =>
    Array.isArray(value)
        ? (value.constructor === Array ? "" : value.constructor.name) + "[" + value.map(show).join(",") + "]"
        : typeof value === "string"
          ? JSON.stringify(value)
          : String(value);

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let conversions = 0;
const counted = {
    valueOf() {
        ++conversions;
        return 1;
    },
};
class Subclass extends Array {}
const withConstructor = [1, 2, 3];
withConstructor.constructor = Subclass;
const withGetter = [1, 2, 3];
Object.defineProperty(withGetter, 1, {
    get() {
        return "got";
    },
});
const frozen = Object.freeze([1, 2, 3]);
const longer = [];
for (let i = 0; i < 100; ++i) longer.push(i);

const receivers = [
    [1, 2, 3, 4, 5],
    [],
    ["a", "b"],
    [1, , 3],
    [1.5, {}, null, undefined],
    Subclass.from([1, 2, 3]),
    withConstructor,
    withGetter,
    frozen,
    { length: 3, 0: "x", 2: "z" },
    "string",
    null,
    new Proxy([1, 2, 3], {}),
];
const bounds = [
    [],
    [0],
    [1],
    [-1],
    [10],
    [-10],
    [1, 3],
    [3, 1],
    [1, -1],
    [-3, -1],
    [0, 2147483647],
    [2147483647],
    [-2147483648, 2],
    [1.5, 3.5],
    ["1", "2"],
    [undefined, 2],
    [1, undefined],
    [counted, counted],
    [NaN, Infinity],
    [-Infinity, -0],
];

// Each function warms up with packed arrays and int32 bounds, so that it is compiled for them, and then meets every
// receiver with every bound.
function check(name, f) {
    let result;
    for (let i = 0; i < 2000; ++i) result = f([1, 2, 3, i], [i & 3, 4]);
    console.log(name, show(result));
    for (const receiver of receivers)
        console.log(" ", show(receiver), bounds.map(b => call(f, receiver, b)).join(" "), "conversions", conversions);
}

check("slice()", array => array.slice());
check("slice(start)", (array, b) => array.slice(b[0]));
check("slice(start, end)", (array, b) => array.slice(b[0], b[1]));
check("slice.call", (array, b) => Array.prototype.slice.call(array, ...b));
check("slice.call(array)", array => Array.prototype.slice.call(array));
check("slice with extra arguments", (array, b) => array.slice(b[0], b[1], counted));
console.log("longer", show(longer.slice(95)), show(longer.slice(-3, -1)), longer.slice().length);

// The result is a new array: changing it or the original after the call does not show in the other.
function copyAndChange(array) {
    const copy = array.slice();
    copy.push(0);
    array[0] = "changed";
    return show(copy) + show(array);
}
let changed = "";
for (let i = 0; i < 2000; ++i) changed = copyAndChange([i, 2]);
console.log("copy and change", changed);

// Element kinds and receivers that the code met first, then others.
function sliceOne(array) {
    return array.slice(1);
}
let sliced = "";
for (let i = 0; i < 2000; ++i) sliced = show(sliceOne([i, i + 1, i + 2]));
console.log("int32 first", sliced);
for (let i = 0; i < 20; ++i) sliced = show(sliceOne([i / 2, "s", {}]));
console.log("mixed later", sliced);
for (let i = 0; i < 20; ++i) sliced = show(sliceOne([i, , 3]));
console.log("holey later", sliced);
for (let i = 0; i < 20; ++i) sliced = show(sliceOne(Subclass.of(i, 2, 3)));
console.log("subclass later", sliced);

// A site keeps its fast path after rare receivers.
function sliceLoop(arrays) {
    let total = 0;
    for (const array of arrays) total += array.slice(1).length;
    return total;
}
for (let i = 0; i < 200; ++i)
    sliceLoop([
        [1, 2],
        [3, 4, 5],
    ]);
console.log("rare receivers", sliceLoop([[1, 2], [1, , 3], withConstructor]), sliceLoop([[1, 2], [3]]));

// Arguments objects.
function argumentsSlice() {
    return Array.prototype.slice.call(arguments, 1);
}
function argumentsSliceAll() {
    return [].slice.call(arguments);
}
let argumentsResult = "";
for (let i = 0; i < 2000; ++i) argumentsResult = show(argumentsSlice(i, 2, 3)) + show(argumentsSliceAll(i, 4));
console.log("arguments", argumentsResult);

// Replacing the builtin inside compiled code takes the slow path.
function replacing(f) {
    const original = Array.prototype.slice;
    let result = "";
    for (let i = 0; i < 2000; ++i) {
        if (i === 1500) Array.prototype.slice = () => "replaced";
        result = f([i]);
    }
    Array.prototype.slice = original;
    console.log("replaced slice", show(result));
}
replacing(array => array.slice());

// The species of arrays changes inside compiled code: the realm stops knowing it, and every slice takes the slow path.
function speciesSlice(array) {
    return array.slice(0, 2);
}
let speciesResult = "";
for (let i = 0; i < 2000; ++i) {
    if (i === 1500) {
        Object.defineProperty(Array, Symbol.species, {
            get() {
                return Subclass;
            },
        });
    }
    speciesResult = show(speciesSlice([i, 1, 2]));
}
console.log("species", speciesResult, show([1, 2].slice()));
