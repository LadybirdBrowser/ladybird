// Calls whose callee is one of a few methods that a property lookup found for the shapes of the receiver call the
// builtins among them through their runtime helpers, or build them inline. Their results and errors must be those of
// the builtins for every receiver and argument, and replaced builtins run instead.

function attempt(f) {
    try {
        return f();
    } catch (error) {
        return error.name;
    }
}

class InternMap extends Map {
    get(key) {
        return "interned " + super.get(key);
    }
}
function lookup(map, key) {
    return map.get(key);
}
const key = {};
const plain = new Map([
    ["a", 1],
    [key, 2],
    [3, 4],
    [-0, 5],
    [NaN, 6],
]);
const interned = new InternMap([["a", 7]]);
for (let i = 0; i < 20; ++i) {
    lookup(plain, "a");
    lookup(interned, "a");
}
console.log(
    lookup(plain, "a"),
    lookup(plain, "b"),
    lookup(plain, key),
    lookup(plain, {}),
    lookup(plain, 3),
    lookup(plain, 3.5),
    lookup(plain, 0),
    lookup(plain, NaN),
    lookup(plain, undefined),
    lookup(interned, "a"),
    lookup(interned, "b")
);

function Thing(n) {
    this.n = n;
}
Thing.prototype.toString = function () {
    return "thing " + this.n;
};
Thing.prototype.valueOf = function () {
    return this.n;
};
function stringOf(value) {
    return value.toString();
}
const tagged = { [Symbol.toStringTag]: "Tagged" };
for (let i = 0; i < 20; ++i) {
    stringOf({});
    stringOf(new Thing(i));
    stringOf(function f() {});
}
console.log(
    stringOf({}),
    stringOf(new Thing(1)),
    stringOf(function f(a) {
        return a;
    }),
    stringOf(class C {}),
    stringOf(() => 1),
    stringOf(Math.max),
    stringOf(tagged),
    stringOf(Object.create(null, { toString: { value: Object.prototype.toString } })),
    stringOf([1, 2]),
    attempt(() => stringOf(Object.create(Date.prototype))),
    stringOf(true)
);

function valueOf(value) {
    return value.valueOf();
}
const object = { a: 1 };
for (let i = 0; i < 20; ++i) {
    valueOf(object);
    valueOf(new Thing(i));
}
const one = [1];
console.log(valueOf(object) === object, valueOf(new Thing(5)), valueOf(one) === one, valueOf(new Date(7)), valueOf(8));

// A site that saw only Object.prototype.valueOf takes the slow path for values that are no objects.
function ownValue(value) {
    return value.valueOf();
}
const objectValueOf = Object.prototype.valueOf;
function bare(f) {
    return f();
}
for (let i = 0; i < 20; ++i) {
    ownValue(object);
    attempt(() => bare(objectValueOf));
}
console.log(
    ownValue(object) === object,
    ownValue({ b: 2 }).b,
    attempt(() => bare(objectValueOf))
);

// Replaced builtins run instead, each in a function of its own.
// Sites that saw several callees call the builtin they saw first through its helper or inline, and every other
// callee as it is, after lookups that saw too many shapes to know the methods.
const manyShapes = [];
for (let i = 0; i < 12; ++i) manyShapes.push({ ["key" + i]: i });
const taggedObject = { [Symbol.toStringTag]: "Tagged" };
const anyReceivers = [
    ...manyShapes,
    new Thing(1),
    5,
    "text",
    true,
    Symbol("s"),
    10n,
    new Number(3),
    [1, 2],
    taggedObject,
    function named() {},
    new Proxy({}, {}),
    Object.create(null),
];
function anyValueOf(value) {
    return value.valueOf();
}
function anyToString(value) {
    return value.toString();
}
const anyMaps = [new Map([["a", 1]]), new InternMap([["a", 2]]), { get: key => "own " + key }];
function anyGet(map, key) {
    return map.get(key);
}
for (let i = 0; i < 40; ++i) {
    anyValueOf(manyShapes[i % 12]);
    anyToString(manyShapes[i % 12]);
    anyGet(anyMaps[0], "a");
}
// Object.prototype.valueOf is its receiver, which only an identity check tells apart from another object.
anyReceivers.forEach((value, index) => {
    const result = attempt(() => anyValueOf(value));
    if (Object(value) === value && value.valueOf === objectValueOf) console.log(index, "itself", result === value);
    else console.log(index, typeof result, typeof result === "symbol" ? result.description : String(result));
});
anyReceivers.forEach((value, index) =>
    console.log(
        index,
        attempt(() => String(anyToString(value)))
    )
);
console.log(
    anyMaps.map(map => anyGet(map, "a")).join(),
    attempt(() => anyGet(Object.create(Map.prototype), "a"))
);
console.log(
    attempt(() => anyValueOf(null)),
    attempt(() => anyToString(undefined))
);

function lookupReplaced(map, key) {
    return map.get(key);
}
for (let i = 0; i < 20; ++i) {
    lookupReplaced(plain, "a");
    lookupReplaced(interned, "a");
}
Map.prototype.get = function (key) {
    return "replaced " + key;
};
console.log(lookupReplaced(plain, "a"), lookupReplaced(interned, "a"));

function stringReplaced(value) {
    return value.toString();
}
for (let i = 0; i < 20; ++i) {
    stringReplaced({});
    stringReplaced(new Thing(i));
}
Object.prototype.toString = function () {
    return "replaced";
};
console.log(stringReplaced({}), stringReplaced(new Thing(2)));

function valueReplaced(value) {
    return value.valueOf();
}
for (let i = 0; i < 20; ++i) valueReplaced(object);
Number.prototype.valueOf = objectValueOf;
console.log(valueReplaced(object) === object, String(valueReplaced(5)), valueReplaced(5) instanceof Number);
Object.prototype.valueOf = function () {
    return "replaced";
};
console.log(valueReplaced(object));

// Sites that saw builtins without a runtime helper first, and builtins with one whose helper declines.
function tally() {
    return "tally";
}
function callFirst(callee, value) {
    return callee(value);
}
const sealedArray = Object.seal([1, 2]);
const frozenArray = Object.freeze([3]);
const proxy = new Proxy({}, {});
const results = [];
for (let i = 0; i < 40; ++i) {
    results.push(callFirst(console.assert, i >= 0));
    results.push(callFirst(Object.isExtensible, i % 2 ? {} : Object.preventExtensions({})));
    results.push(callFirst(Reflect.isExtensible, proxy));
    results.push(callFirst(Object.isExtensible, i));
    results.push(callFirst(Object.isFrozen, i % 3 ? frozenArray : { i }));
    results.push(callFirst(Object.isSealed, i % 3 ? sealedArray : proxy));
    results.push(callFirst(tally, i));
}
console.log(results.map(String).join(","));
try {
    callFirst(Reflect.isExtensible, 1);
} catch (error) {
    console.log(error.constructor.name);
}

function reverseOf(value) {
    return value.reverse();
}
const reversed = [];
for (let i = 0; i < 40; ++i) {
    const packed = [i, i + 1, i + 2];
    reversed.push(reverseOf(packed) === packed, packed.join(""));
    reversed.push(reverseOf({ length: 2, 0: "a", 1: "b", reverse: Array.prototype.reverse })[0]);
    reversed.push(reverseOf({ reverse: tally }));
    const holey = reverseOf([i, , i + 1]);
    reversed.push(holey.join("-"), 1 in holey);
}
console.log(reversed.join(","));
