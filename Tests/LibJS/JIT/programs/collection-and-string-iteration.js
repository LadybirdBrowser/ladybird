// Compiled code takes the steps of Map, Set and String iterators whose next method is the builtin one through the
// runtime, without calling the method, in for-of loops and destructuring, and calls their next methods through
// runtime helpers. What the loops see must be the interpreter's when the collections change while they are iterated,
// when iterators are done, for iterators and next methods of other kinds, and when next methods are replaced.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    if (typeof value === "object" && value !== null) return value.name ?? "object";
    if (Object.is(value, -0)) return "-0";
    return String(value);
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each function warms up on small collections, so that its loop is compiled, and then meets the cases below.
function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) {
        const args = warmUp(i);
        sum += call(f, ...(Array.isArray(args) ? args : [args])).length;
    }
    return (...args) => console.log(name, sum, call(f, ...args));
}

const entries = map => {
    const seen = [];
    for (const [key, value] of map) seen.push(key + ":" + show(value));
    return seen;
};
const keys = map => {
    const seen = [];
    for (const key of map.keys()) seen.push(key);
    return seen;
};
const values = map => {
    const seen = [];
    for (const value of map.values()) seen.push(value);
    return seen;
};
const setValues = set => {
    const seen = [];
    for (const value of set) seen.push(value);
    return seen;
};
const setEntries = set => {
    const seen = [];
    for (const entry of set.entries()) seen.push(entry);
    return seen;
};
const characters = string => {
    const seen = [];
    for (const character of string) seen.push(character + character.length);
    return seen;
};
const smallMap = i =>
    new Map([
        [i, i * 2],
        [-0, NaN],
        ["k", { name: "object" }],
    ]);
const smallSet = i => new Set([i, -0, NaN, "s"]);
const smallString = i => "ab\u{1F600}c" + i + "\uD800";

check("entries", entries, smallMap)(smallMap(7));
check("keys", keys, smallMap)(smallMap(7));
check("values", values, smallMap)(smallMap(7));
check("set values", setValues, smallSet)(smallSet(7));
check("set entries", setEntries, smallSet)(smallSet(7));
check("characters", characters, smallString)(smallString(7));
check("empty", entries, smallMap)(new Map());
check("empty set", setValues, smallSet)(new Set());
check("empty string", characters, smallString)("");

class CountingMap extends Map {}
class CountingSet extends Set {}
check("subclass entries", entries, smallMap)(new CountingMap([[1, 2]]));
check("subclass values", setValues, smallSet)(new CountingSet([3, 4]));

// A loop compiled for the kinds of iterators it saw steps iterators of other kinds in its slow path.
const anyValues = iterable => {
    const seen = [];
    for (const value of iterable) seen.push(value);
    return seen;
};
const unseen = check("unseen kinds", anyValues, smallSet);
unseen(smallMap(1));
unseen(smallString(1));
unseen([1, 2].values());
unseen(
    (function* () {
        yield 1;
    })()
);

// Changes while a loop iterates: removed entries are skipped, added ones are visited, a removed and added again key
// comes last, and clearing ends the iteration, also where it compacts the entries.
const changing = (map, change) => {
    const seen = [];
    let step = 0;
    for (const [key] of map) {
        seen.push(key);
        change(map, key, step++);
    }
    return seen;
};
const changes = {
    "delete current": (map, key) => map.delete(key),
    "delete next": (map, key) => map.delete(key + 1),
    add: (map, key, step) => step < 5 && map.set(100 + step, 0),
    "delete and add": (map, key, step) => step === 1 && map.delete(0) && map.set(0, 0),
    clear: (map, key, step) => step === 2 && map.clear(),
    "clear and add": (map, key, step) => step === 2 && (map.clear(), map.set(50, 0)),
    compact: (map, key, step) => {
        if (step === 1) for (let i = 2; i < 40; ++i) map.delete(i);
    },
};
const many = () => new Map(Array.from({ length: 50 }, (_, i) => [i, i]));
for (const [name, change] of Object.entries(changes)) check("map " + name, map => changing(map, change), many)(many());

const changingSet = (set, change) => {
    const seen = [];
    let step = 0;
    for (const value of set) {
        seen.push(value);
        change(set, value, step++);
    }
    return seen;
};
const manyValues = () => new Set(Array.from({ length: 50 }, (_, i) => i));
check("set delete current", set => changingSet(set, (set, value) => set.delete(value)), manyValues)(manyValues());
check(
    "set add",
    set => changingSet(set, (set, value, step) => step < 5 && set.add(100 + step)),
    manyValues
)(manyValues());
check(
    "set delete and add",
    set => changingSet(set, (set, value, step) => step === 1 && set.delete(0) && set.add(0)),
    manyValues
)(manyValues());
check("set clear", set => changingSet(set, (set, value, step) => step === 3 && set.clear()), manyValues)(manyValues());

// Garbage collected while iterating: the entries made for each step stay what they were.
check(
    "entries across gc",
    map => {
        const seen = [];
        for (const entry of map) {
            if (entry[0] === 1) gc();
            seen.push(entry);
        }
        return seen.map(entry => entry.join(":"));
    },
    smallMap
)(smallMap(1));

// Destructuring steps the iterators too, and stops where the pattern ends.
const destructure = (map, set, string) => {
    const [[firstKey], , third] = map;
    const [a, b, ...rest] = set;
    const [c, , d] = string;
    return [firstKey, show(third), a, b, rest.length, c, d];
};
check("destructuring", destructure, i => [smallMap(i), smallSet(i), smallString(i)])(
    new Map([[1, 1]]),
    new Set([1, 2, 3, 4]),
    "x\u{1F600}y"
);

// An iterator that a loop left keeps its position, and a done iterator stays done.
const resumed = map => {
    const iterator = map.keys();
    const seen = [];
    for (const key of iterator) {
        seen.push(key);
        if (seen.length === 2) break;
    }
    for (const key of iterator) seen.push("then " + key);
    for (const key of iterator) seen.push("again " + key);
    map.set("late", 0);
    seen.push(show(iterator.next().value), show(iterator.next().done));
    return seen;
};
check("resumed", resumed, smallMap)(smallMap(3));

// Explicit calls of the next methods, also with the this value of another kind, which throws.
const nextOf = iterator => {
    const step = iterator.next();
    return [step.value, step.done];
};
const stepAll = iterator => {
    const seen = [];
    for (let step = iterator.next(); !step.done; step = iterator.next()) seen.push(step.value);
    seen.push(iterator.next().done, iterator.next().value);
    return seen;
};
check("next of map", stepAll, i => smallMap(i).entries())(smallMap(5).entries());
check("next of set", stepAll, i => smallSet(i).values())(smallSet(5).values());
check("next of string", stepAll, i => smallString(i)[Symbol.iterator]())(smallString(5)[Symbol.iterator]());
const mapNext = new Map().keys().next;
const setNext = new Set().values().next;
const stringNext = ""[Symbol.iterator]().next;
const iterators = () => [new Map([[1, 2]]).keys(), new Set([3]).values(), "4"[Symbol.iterator](), [5].values()];
for (const [name, own] of [
    ["map next", () => new Map([[1, 2]]).keys()],
    ["set next", () => new Set([3]).values()],
    ["string next", () => "4"[Symbol.iterator]()],
]) {
    const f = new Function("iterator", "const step = iterator.next(); return step.value + '/' + step.done;");
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += f(own()).length;
    // NB: Iterators of other kinds that inherit the next method have the shape of iterators of this kind.
    const prototype = Object.getPrototypeOf(own());
    const others = iterators().map(iterator => Object.setPrototypeOf(iterator, prototype));
    others.push(Object.create(prototype), Object.create(own()));
    console.log(name, sum, others.map(other => call(f, other)).join(" "));
}

// A loop over an iterator whose next method is the builtin of another kind of iterator calls it, which throws.
const borrowed = (iterator, next) => {
    const seen = [];
    for (const value of { [Symbol.iterator]: () => ({ __proto__: iterator, next }) }) seen.push(value);
    return seen;
};
const borrowedLoop = check("borrowed", borrowed, () => [new Map([[1, 2]]).keys(), mapNext]);
borrowedLoop(new Map([[1, 2]]).keys(), mapNext);
const mixed = iterator => {
    const seen = [];
    for (const value of { [Symbol.iterator]: () => iterator }) seen.push(value);
    return seen;
};
check("mixed", mixed, i => smallSet(i).values())(
    Object.setPrototypeOf(new Set([1]).values(), Object.getPrototypeOf(new Map().keys()))
);

// Next methods replaced after the code was compiled are called. This part comes last, as it changes the realm.
const mapIteratorPrototype = Object.getPrototypeOf(new Map().keys());
const setIteratorPrototype = Object.getPrototypeOf(new Set().values());
const stringIteratorPrototype = Object.getPrototypeOf(""[Symbol.iterator]());
const replace = (prototype, original) => {
    let count = 0;
    prototype.next = function () {
        const step = original.call(this);
        if (!step.done) step.value = "replaced " + show(step.value) + " " + ++count;
        return step;
    };
};
const loops = [
    check("keys before replacing", keys, smallMap),
    check("set values before replacing", setValues, smallSet),
    check("characters before replacing", characters, smallString),
];
replace(mapIteratorPrototype, mapNext);
replace(setIteratorPrototype, setNext);
replace(stringIteratorPrototype, stringNext);
loops[0](smallMap(2));
loops[1](smallSet(2));
loops[2]("ab");
// The realm stops watching the next methods for good once they change, so the loop after the restore calls the builtin
// next method.
mapIteratorPrototype.next = mapNext;
setIteratorPrototype.next = setNext;
stringIteratorPrototype.next = stringNext;
loops[0](smallMap(2));
