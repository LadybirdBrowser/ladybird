// Compiled code computes the builtins that return their this value inline: %IteratorPrototype%[@@iterator],
// %AsyncIteratorPrototype%[@@asyncIterator] and the @@species getters, called as methods, called through call(), and
// read as getters, also with a computed key. What they give must be the interpreter's for every this value, and when
// the properties are replaced, redefined or deleted.

const show = value => {
    if (typeof value === "function") return "function " + value.name;
    if (typeof value === "object" && value !== null) return Object.prototype.toString.call(value);
    if (typeof value === "symbol") return value.toString();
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

const iteratorMethod = Object.getPrototypeOf(Object.getPrototypeOf([].values()))[Symbol.iterator];
const asyncIteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}).prototype);
const asyncIteratorMethod = asyncIteratorPrototype[Symbol.asyncIterator];
const speciesGetter = Object.getOwnPropertyDescriptor(Map, Symbol.species).get;

class MyArray extends Array {}
class MyPromise extends Promise {}
const constructors = [Array, ArrayBuffer, SharedArrayBuffer, Uint8Array, Map, Set, Promise, RegExp, MyArray, MyPromise];
const species = Symbol.species;

const method = check(
    "method",
    value => value[Symbol.iterator](),
    i => [1, 2].values()
);
const methodOfMap = check(
    "method of map iterator",
    value => value[Symbol.iterator](),
    () => new Map().keys()
);
const called = check(
    "call",
    value => iteratorMethod.call(value),
    i => [i, "s", null, undefined, {}][i % 5]
);
const asyncCalled = check(
    "async call",
    value => asyncIteratorMethod.call(value),
    i => [i, {}][i & 1]
);
const getterCalled = check(
    "species getter call",
    value => speciesGetter.call(value),
    i => [i, Map][i & 1]
);
const named = check(
    "named species",
    C => C[Symbol.species],
    i => constructors[i % constructors.length]
);
const computed = check(
    "computed species",
    C => C[species],
    i => constructors[i % 3]
);
const one = check(
    "one species",
    C => C[species],
    () => Map
);

const all = [method, methodOfMap, called, asyncCalled, getterCalled, named, computed, one];
const run = (...args) => {
    for (const f of all) f(...args);
};

run([3].values());
run(Map);
run(Set);
run(MyArray);
run(42);
run("string");
run(Symbol.iterator);
run(null);
run(undefined);
run(Object.create(Map));

// An own species of a subclass, a redefined species getter, and a deleted one.
class OwnSpecies extends Map {
    static get [Symbol.species]() {
        return Set;
    }
}
run(OwnSpecies);
Object.defineProperty(Set, Symbol.species, { get: () => "redefined", configurable: true });
run(Set);
Object.defineProperty(Set, Symbol.species, { value: "data", configurable: true });
run(Set);
delete Set[Symbol.species];
run(Set);
Object.defineProperty(Map, Symbol.species, { get: speciesGetter, configurable: true });
run(Map);

// A replaced and a deleted %IteratorPrototype%[@@iterator].
const iteratorPrototype = Object.getPrototypeOf(Object.getPrototypeOf([].values()));
iteratorPrototype[Symbol.iterator] = function () {
    return "replaced";
};
run([1].values());
delete iteratorPrototype[Symbol.iterator];
run([1].values());
iteratorPrototype[Symbol.iterator] = iteratorMethod;
run([1].values());
