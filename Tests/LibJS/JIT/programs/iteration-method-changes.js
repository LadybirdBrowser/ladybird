// Compiled for-of loops over Maps, Sets and iterators depend on the iteration methods being the builtins of the realm.
// What they see must be the interpreter's when a method changes in the middle of a loop, when the prototypes get
// getters, other prototypes or `return` methods, and for proxies.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    return String(value);
};

function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const map = new Map([
    [1, "a"],
    [2, "b"],
    [3, "c"],
]);
const set = new Set(["x", "y", "z"]);
const array = [4, 5, 6];

// A proxy of a Map has no [[MapData]], so the builtin @@iterator throws.
function loopOver(iterable) {
    const seen = [];
    for (const value of iterable) seen.push(value);
    return seen;
}
let warm = 0;
for (let i = 0; i < 1000; ++i) warm += loopOver(i & 1 ? map : set).length;
console.log(
    "proxy",
    warm,
    attempt(() => loopOver(new Proxy(map, {})))
);

// %Map.prototype%[@@iterator] replaced in the middle of a loop: the loop goes on with the iterator it got, and the next
// loop in the same activation gets the replacement.
let replaceAt = -1;
const replacement = function* () {
    yield "replaced";
};
const originalMapIterator = Map.prototype[Symbol.iterator];
function twoLoops(collection) {
    const seen = [];
    for (const [key] of collection) {
        seen.push(key);
        if (key === replaceAt) Map.prototype[Symbol.iterator] = replacement;
    }
    for (const entry of collection) seen.push(entry);
    return seen;
}
warm = 0;
for (let i = 0; i < 1000; ++i) warm += twoLoops(map).length;
replaceAt = 2;
console.log(
    "replaced mid-loop",
    warm,
    attempt(() => twoLoops(map))
);
replaceAt = -1;
console.log(
    "replaced",
    warm,
    attempt(() => twoLoops(map))
);
Map.prototype[Symbol.iterator] = originalMapIterator;
console.log(
    "restored",
    warm,
    attempt(() => twoLoops(map))
);

// `return` methods on the iterator prototypes, which destructuring and break call.
const calls = [];
const prototypes = [
    ["map", Object.getPrototypeOf(map.keys()), () => map],
    ["set", Object.getPrototypeOf(set.values()), () => set],
    ["array", Object.getPrototypeOf(array.values()), () => array.values()],
];
function firstAndBreak(iterable) {
    const [first] = iterable;
    for (const value of iterable) {
        if (value !== undefined) break;
    }
    return first;
}
for (const [name, , iterable] of prototypes) {
    warm = 0;
    for (let i = 0; i < 1000; ++i) warm += show(firstAndBreak(iterable())).length;
    console.log(
        "before return",
        name,
        warm,
        attempt(() => firstAndBreak(iterable()))
    );
}
for (const [name, prototype, iterable] of prototypes) {
    prototype.return = function () {
        calls.push(name);
        return {};
    };
    console.log(
        "return",
        name,
        attempt(() => firstAndBreak(iterable())),
        calls.join()
    );
    delete prototype.return;
}

// Getters as @@iterator and next of the prototypes, and another prototype of %MapIteratorPrototype%.
const setIteratorPrototype = Object.getPrototypeOf(set.values());
const originalSetNext = setIteratorPrototype.next;
Object.defineProperty(setIteratorPrototype, "next", {
    get() {
        calls.push("next getter");
        return originalSetNext;
    },
    configurable: true,
});
console.log(
    "next getter",
    attempt(() => loopOver(set)),
    calls.length
);
Object.defineProperty(setIteratorPrototype, "next", {
    value: originalSetNext,
    writable: true,
    configurable: true,
});
const originalSetIterator = Set.prototype[Symbol.iterator];
Object.defineProperty(Set.prototype, Symbol.iterator, {
    get() {
        calls.push("iterator getter");
        return originalSetIterator;
    },
    configurable: true,
});
console.log(
    "iterator getter",
    attempt(() => loopOver(set)),
    calls.length
);
Object.defineProperty(Set.prototype, Symbol.iterator, {
    value: originalSetIterator,
    writable: true,
    configurable: true,
});
const mapIteratorPrototype = Object.getPrototypeOf(map.keys());
const iteratorPrototype = Object.getPrototypeOf(mapIteratorPrototype);
Object.setPrototypeOf(mapIteratorPrototype, {
    [Symbol.iterator]() {
        return ["other prototype"].values();
    },
});
console.log(
    "other prototype",
    attempt(() => loopOver(map.keys())),
    attempt(() => loopOver(map))
);
Object.setPrototypeOf(mapIteratorPrototype, iteratorPrototype);
console.log(
    "prototype restored",
    attempt(() => loopOver(map.keys())),
    attempt(() => loopOver(map))
);
