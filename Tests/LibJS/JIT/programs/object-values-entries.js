// Compiled code calls Object.values and Object.entries through runtime helpers for objects whose shapes and storage
// hold their own properties. Their results must be the interpreter's for every argument: getters, also ones that
// change the object, proxies, indexed properties, exotic objects and primitives take the slow path.

const show = value => {
    try {
        return JSON.stringify(value);
    } catch (e) {
        return "unshowable " + e.constructor.name;
    }
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let log = [];
const getters = {
    a: 1,
    get b() {
        log.push("b");
        return 2;
    },
    c: 3,
};
const changing = {
    a: 1,
    get b() {
        log.push("delete c, add d");
        delete this.c;
        this.d = 4;
        return 2;
    },
    c: 3,
};
const hiding = {
    get a() {
        log.push("hide b");
        Object.defineProperty(this, "b", { enumerable: false });
        return 1;
    },
    b: 2,
};
const nonEnumerable = Object.defineProperty({ x: 1, y: 2 }, "x", { enumerable: false });
const dictionary = {};
for (let i = 0; i < 100; ++i) dictionary["key" + i] = i;
delete dictionary.key50;
class Point {
    constructor(x, y) {
        this.x = x;
        this.y = y;
    }
    get length() {
        return 0;
    }
}
function argumentsOf() {
    return arguments;
}
const withPrototype = Object.create({ inherited: 1 });
withPrototype.own = 2;
const nullPrototype = Object.create(null);
nullPrototype.z = 26;
const proxy = new Proxy(
    { p: 1, q: 2 },
    {
        ownKeys(target) {
            log.push("ownKeys");
            return Reflect.ownKeys(target);
        },
        get(target, key) {
            log.push("get " + String(key));
            return target[key];
        },
    }
);

const argumentsList = [
    { a: 1, b: "two", c: null },
    {},
    getters,
    changing,
    hiding,
    nonEnumerable,
    { [Symbol("s")]: 1, t: 2 },
    { 2: "two", 1: "one", b: "b", a: "a" },
    [1, , 3],
    [],
    "str",
    42,
    true,
    Symbol("x"),
    null,
    undefined,
    new Point(1, 2),
    Object.freeze({ f: 1 }),
    Object.seal({ s: 1 }),
    withPrototype,
    nullPrototype,
    function named(a, b) {},
    class K {},
    argumentsOf(1, 2),
    new Map([[1, 2]]),
    new Uint8Array([7, 8]),
    new Error("message"),
    new String("ab"),
    /re/g,
    proxy,
];

// Each function warms up with plain objects, so that it is compiled for them, and then meets every argument.
function check(name, f) {
    let result;
    for (let i = 0; i < 2000; ++i) result = f({ x: i & 3, y: "y" });
    console.log(name, show(result));
    for (const argument of argumentsList) {
        log = [];
        console.log(" ", call(f, argument), log.join(","));
    }
    console.log("  dictionary", call(f, dictionary).length);
}

check("values", o => Object.values(o));
check("entries", o => Object.entries(o));
check("values with extra arguments", o => Object.values(o, 1, 2));
check("entries.call", o => Object.entries.call(null, o));
check("values and entries", o => [Object.values(o), Object.entries(o)]);

// Shapes that the code met first, then others: more properties, other orders, deleted properties.
function both(o) {
    return show(Object.values(o)) + show(Object.entries(o));
}
let result = "";
for (let i = 0; i < 2000; ++i) result = both({ a: i & 1 });
console.log("one shape", result);
const later = [
    { b: 1, a: 2 },
    { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8 },
    Object.assign({ a: 1, b: 2 }, { c: 3 }),
];
const deleted = { a: 1, b: 2, c: 3 };
delete deleted.b;
later.push(deleted);
for (let i = 0; i < 2000; ++i) result = both(later[i % later.length]);
console.log("other shapes", later.map(both).join(" "));

// A site keeps its fast path after rare arguments.
function valuesLoop(objects) {
    let total = 0;
    for (const object of objects) total += Object.values(object).length;
    return total;
}
for (let i = 0; i < 200; ++i) valuesLoop([{ a: 1 }, { b: 1, c: 2 }]);
console.log("rare arguments", valuesLoop([{ a: 1 }, getters, [1, 2, 3], "four"]), valuesLoop([{ a: 1 }, { b: 2 }]));

// Values that change inside compiled code are read anew.
function valuesAfterStore(object, value) {
    object.a = value;
    return Object.values(object)[0];
}
let stored = 0;
for (let i = 0; i < 2000; ++i) stored += valuesAfterStore({ a: 0, b: 1 }, i);
console.log("stored", stored);

// Replacing a builtin inside compiled code takes the slow path.
function replacing(name, f) {
    const original = Object[name];
    let replaced = "";
    for (let i = 0; i < 2000; ++i) {
        if (i === 1500) Object[name] = () => "replaced";
        replaced = f({ i });
    }
    Object[name] = original;
    console.log("replaced", name, show(replaced));
}
replacing("values", o => Object.values(o));
replacing("entries", o => Object.entries(o));

// Object.entries of an object with many properties makes an array per entry, enough of them that collections run while
// it makes them. Every entry must keep its key and its value.
const wide = {};
for (let i = 0; i < 100; ++i) wide["k" + i] = "v" + i;
function wideEntries() {
    let checked = 0;
    for (let round = 0; round < 3000; ++round) {
        const entries = Object.entries(wide);
        for (let i = 0; i < entries.length; i += 33) {
            if (entries[i][0] !== "k" + i || entries[i][1] !== "v" + i)
                return "wrong entry " + i + " in round " + round;
            ++checked;
        }
    }
    return checked;
}
console.log("wide entries", wideEntries());
