// Array.prototype.map and filter make their arrays with ArraySpeciesCreate, which compiled code calls through a
// runtime helper where it is ArrayCreate, and as the abstract operation otherwise. The results must be the
// interpreter's, also where a site that saw plain arrays gets subclasses, arrays with their own constructor or
// array-likes later, and after @@species of Array changes.

function map(array) {
    return array.map(x => x + 1);
}
function filter(array) {
    return array.filter(x => x & 1);
}
function show(array) {
    const kind = Array.isArray(array) ? (Object.getPrototypeOf(array)?.constructor?.name ?? "null") : typeof array;
    return kind + ":" + Array.from(array).join(",");
}
function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let sum = 0;
for (let i = 0; i < 3000; ++i) {
    sum += map([i, 1, 2])[0];
    sum += filter([i, 1, 2, 3]).length;
}
console.log("warm", sum);

class Sub extends Array {}
const own = [1, 2];
own.constructor = Sub;
const nullConstructor = [5];
nullConstructor.constructor = undefined;
const badSpecies = [5];
badSpecies.constructor = { [Symbol.species]: "nope" };
const cases = [
    ["subclass", Sub.from([1, 2, 3])],
    ["own constructor", own],
    ["undefined constructor", nullConstructor],
    ["bad species", badSpecies],
    ["holes", [1, , 3]],
    ["empty", []],
    ["proxy", new Proxy([1, 2], {})],
];
for (const [name, array] of cases) console.log(name, call(map, array), call(filter, array));
console.log("array-like", show(Array.prototype.map.call({ length: 2, 0: 1, 1: 2 }, x => x * 3)));

let again = 0;
for (let i = 0; i < 1000; ++i) again += map([i]).length + filter([1, i]).length;
console.log("again", again);

// After @@species of Array changes, plain arrays make arrays of the species.
const original = Object.getOwnPropertyDescriptor(Array, Symbol.species);
Object.defineProperty(Array, Symbol.species, { get: () => Sub, configurable: true });
console.log("changed species", call(map, [1, 2]), call(filter, [1, 2, 3]));
Object.defineProperty(Array, Symbol.species, original);
console.log("restored species", call(map, [1, 2]), call(filter, [1, 2, 3]));
Array.prototype.constructor = Sub;
console.log("changed constructor", call(map, [1, 2]));
Array.prototype.constructor = Array;
console.log("restored constructor", call(map, [1, 2]));
