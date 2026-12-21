// Compiled for-of loops, spreads and destructuring get the iterators of Maps, Sets, their iterators and array
// iterators without calling a method, while the methods involved are the builtins of the realm. What they see must
// be the interpreter's when an iterator or collection has methods of its own, when the methods of the prototypes are
// replaced or deleted, for subclasses, for iterators already stepped, and while the collections change.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    if (typeof value === "object" && value !== null) return Object.prototype.toString.call(value);
    return String(value);
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += call(f, warmUp(i)).length;
    return (...args) => console.log(name, sum, call(f, ...args));
}

const loop = iterable => {
    const seen = [];
    for (const value of iterable) seen.push(value);
    return seen;
};
const spread = iterable => [...iterable];
const destructure = iterable => {
    const [first, , third] = iterable;
    return [first, third];
};

const map = new Map([
    [1, "a"],
    [2, "b"],
    [3, "c"],
]);
const set = new Set(["x", "y", "z"]);
const array = [4, 5, 6];
const typed = new Int8Array([7, 8, 9]);

const cases = [];
for (const [name, f] of [
    ["loop", loop],
    ["spread", spread],
    ["destructure", destructure],
]) {
    cases.push(check(name + " map", f, () => map));
    cases.push(check(name + " map keys", f, () => map.keys()));
    cases.push(check(name + " set", f, () => set));
    cases.push(check(name + " set entries", f, () => set.entries()));
    cases.push(check(name + " array entries", f, () => array.entries()));
    cases.push(check(name + " typed values", f, () => typed.values()));
    cases.push(check(name + " mixed", f, i => [map, set, map.values(), set.values(), array.keys()][i % 5]));
}

const run = (...args) => {
    for (const f of cases) f(...args);
};

class MyMap extends Map {}
class MySet extends Set {}
run(new MyMap([[0, 1]]));
run(new MySet([0]));
run([1, 2, 3]);
run("abc");
run(new Uint8Array([1, 2]).keys());

// Iterators already stepped, or done.
const stepped = map.entries();
stepped.next();
run(stepped);
const done = set.values();
for (const _ of done);
run(done);

// Iterators and collections with methods of their own.
const ownNext = map.keys();
ownNext.next = () => ({ value: "own", done: true });
run(ownNext);
const ownIterator = set.values();
ownIterator[Symbol.iterator] = () => [9].values();
run(ownIterator);
const ownMap = new Map([[5, 5]]);
ownMap[Symbol.iterator] = function* () {
    yield "own map";
};
run(ownMap);
const arrayIterator = array.values();
Object.setPrototypeOf(arrayIterator, Object.getPrototypeOf([].keys()));
run(arrayIterator);
const reparented = array.values();
Object.setPrototypeOf(reparented, {
    next: () => ({ done: true }),
    [Symbol.iterator]() {
        return this;
    },
});
run(reparented);

// The collection changes while it is iterated. This part comes before the changes of the methods below, as loops
// compiled after a change of the Set methods call the builtin methods.
function grow(collection) {
    const seen = [];
    for (const value of collection) {
        if (seen.length < 3) collection.add(value + "!");
        seen.push(value);
    }
    return seen;
}
let total = 0;
for (let i = 0; i < 500; ++i) total += grow(new Set(["g" + (i & 3)])).length;
console.log("grown", total, show(grow(new Set(["h"]))));

// Replaced and deleted methods of the prototypes, restored afterwards.
const iteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf([].values()));
const mapIteratorPrototype = Object.getPrototypeOf(map.keys());
const arrayIteratorPrototype = Object.getPrototypeOf(array.values());
const originalIterator = iteratorPrototype[Symbol.iterator];
iteratorPrototype[Symbol.iterator] = function () {
    return ["replaced"].values();
};
run(map.keys());
run(array.entries());
iteratorPrototype[Symbol.iterator] = originalIterator;
run(map.keys());

const originalMapNext = mapIteratorPrototype.next;
mapIteratorPrototype.next = function () {
    return { value: "next", done: (this.stop = !this.stop) };
};
run(map);
run(map.keys());
mapIteratorPrototype.next = originalMapNext;
run(map);

mapIteratorPrototype[Symbol.iterator] = () => ["map iterator own"].values();
run(map.keys());
run(map);
delete mapIteratorPrototype[Symbol.iterator];
run(map.keys());

const originalMapIterator = Map.prototype[Symbol.iterator];
Map.prototype[Symbol.iterator] = Map.prototype.keys;
run(map);
Map.prototype[Symbol.iterator] = originalMapIterator;
run(map);

const originalSetIterator = Set.prototype[Symbol.iterator];
delete Set.prototype[Symbol.iterator];
run(set);
Set.prototype[Symbol.iterator] = originalSetIterator;
run(set);

const originalArrayNext = arrayIteratorPrototype.next;
arrayIteratorPrototype.next = function () {
    return { value: "array next", done: (this.stop = !this.stop) };
};
run(array.keys());
arrayIteratorPrototype.next = originalArrayNext;
run(array.keys());
