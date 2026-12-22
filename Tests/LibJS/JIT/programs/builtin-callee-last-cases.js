// Call sites whose lookup saw too many shapes to know the method, and whose first callee was a function of the page,
// build the builtin they called last through its runtime helper or inline. Results and errors must be those of the
// builtin for every receiver and argument, callees the site never saw must still be called, and replaced builtins run
// instead.

function attempt(f) {
    try {
        return f();
    } catch (error) {
        return error.name;
    }
}

function Thing(n) {
    this.n = n;
}
Thing.prototype.valueOf = function () {
    return this.n;
};
Thing.prototype.toString = function () {
    return "thing " + this.n;
};
Thing.prototype.get = function (key) {
    return "thing get " + key;
};
function Other(n) {
    this.n = n;
}
Other.prototype.valueOf = function () {
    return -this.n;
};
Other.prototype.toString = function () {
    return "other " + this.n;
};
Other.prototype.get = function (key) {
    return "other get " + key;
};

const objects = [];
for (let i = 0; i < 16; ++i) objects.push({ ["key" + i]: i });
const maps = [];
for (let i = 0; i < 16; ++i) {
    const map = new Map([
        ["a", i],
        [i, 2 * i],
    ]);
    map["key" + i] = i;
    maps.push(map);
}
const functions = [];
for (let i = 0; i < 16; ++i) {
    const f = function named() {};
    f["key" + i] = i;
    functions.push(f);
}

function valueOf(value) {
    return value.valueOf();
}
function stringOf(value) {
    return value.toString();
}
function lookup(map, key) {
    return map.get(key);
}

// The first callee is a function of the page; the many calls after it are builtins, with one call in 32 of the
// function, so the sites stay polymorphic.
let sum = 0;
for (let i = 0; i < 4000; ++i) {
    const thing = new Thing(i);
    if (i % 32 === 0) {
        sum += valueOf(thing) + stringOf(thing).length + lookup(thing, "a").length;
        continue;
    }
    if (valueOf(objects[i & 15]) === objects[i & 15]) sum += 1;
    sum += stringOf(objects[i & 15]).length;
    sum += stringOf(functions[i & 15]).length;
    sum += lookup(maps[i & 15], i & 1 ? "a" : i & 15);
}
console.log("warm", sum);

// Each receiver kind after the warm-up: the builtins, the function seen first, a function never seen, primitives,
// null and undefined.
const tagged = { [Symbol.toStringTag]: "Tagged" };
let getterRuns = 0;
const getterTagged = {
    get [Symbol.toStringTag]() {
        ++getterRuns;
        return "Getter";
    },
};
const frozen = Object.freeze({ frozen: true });
const proxy = new Proxy({}, {});
const arrayObject = [1, 2];
const nullPrototype = Object.create(null);
nullPrototype.valueOf = Object.prototype.valueOf;
nullPrototype.toString = Object.prototype.toString;
const receivers = [
    objects[3],
    new Thing(7),
    new Other(8),
    tagged,
    getterTagged,
    frozen,
    proxy,
    arrayObject,
    nullPrototype,
    functions[2],
    5,
    1.5,
    "str",
    true,
    Symbol("s"),
    10n,
    null,
    undefined,
];
for (const receiver of receivers) {
    const value = attempt(() => valueOf(receiver));
    console.log(
        "valueOf",
        typeof value,
        value === receiver,
        typeof value === "object" || typeof value === "symbol" ? "" : String(value),
        attempt(() => stringOf(receiver))
    );
}
console.log("getter runs", getterRuns);

// Map.prototype.get for keys of every kind, receivers that are no maps, and a subclass.
const objectKey = {};
const keyed = new Map([
    ["a", 1],
    [objectKey, 2],
    [3, 4],
    [-0, 5],
    [NaN, 6],
    [10n, 7],
]);
keyed["extra"] = 1;
class SubMap extends Map {}
const sub = new SubMap([["a", "sub"]]);
const mapLike = Object.create(Map.prototype);
for (const key of ["a", "b", objectKey, {}, 3, 3.5, 0, -0, NaN, 10n, undefined, null]) {
    console.log("get", String(attempt(() => lookup(keyed, key))));
}
console.log(
    "get receivers",
    lookup(sub, "a"),
    lookup(new Thing(1), "x"),
    lookup(new Other(1), "y"),
    attempt(() => lookup(mapLike, "a")),
    attempt(() => lookup(new WeakMap(), objectKey)),
    attempt(() => lookup({ get: 5 }, "a")),
    attempt(() => lookup(null, "a"))
);

// Mutation inside the compiled code: the maps change between calls, and garbage collection runs between them.
for (let i = 0; i < 200; ++i) {
    const map = maps[i & 15];
    map.set("a", i);
    if (i % 50 === 0) gc();
    if (lookup(map, "a") !== i) console.log("stale get", i);
    map.delete("a");
    if (lookup(map, "a") !== undefined) console.log("deleted get", i);
    map.set("a", i & 15);
}
console.log("mutation done");

// Many operands at once.
const values = [];
for (let i = 0; i < 32; ++i) values.push(lookup(maps[i & 15], i & 15), stringOf(objects[i & 15]));
console.log("operands", values.join(","));

// Replaced builtins run instead, and so do functions installed later.
Object.prototype.valueOf = function () {
    return "replaced valueOf";
};
Object.prototype.toString = function () {
    return "replaced toString";
};
Map.prototype.get = function (key) {
    return "replaced get " + key;
};
console.log("replaced", valueOf(objects[1]), stringOf(objects[2]), lookup(maps[3], "a"), stringOf(functions[1]));
Function.prototype.toString = function () {
    return "replaced function toString";
};
console.log("replaced function", stringOf(functions[1]), stringOf(new Thing(2)));
