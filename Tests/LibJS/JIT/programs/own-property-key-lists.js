// Compiled code calls Reflect.ownKeys, Object.getOwnPropertySymbols and Object.getOwnPropertyNames through runtime
// helpers that list the keys of objects with the ordinary [[OwnPropertyKeys]]: index keys in ascending order, then
// string keys and then symbol keys in the order they were made. What the calls give must be the interpreter's, for
// holes, sparse indices, deleted and non-enumerable properties, private names, exotic objects and primitives.

const show = key => (typeof key === "symbol" ? key.toString() : JSON.stringify(key));

function attempt(f, ...args) {
    try {
        return f(...args)
            .map(show)
            .join(",");
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const ownKeys = object => Reflect.ownKeys(object);
const symbols = object => Object.getOwnPropertySymbols(object);
const names = object => Object.getOwnPropertyNames(object);
const functions = [ownKeys, symbols, names];

const s1 = Symbol("s1");
const s2 = Symbol.for("s2");
for (let i = 0; i < 3000; ++i) for (const f of functions) f(i & 1 ? { a: i, [s1]: 1 } : { b: i, c: 1 });

const mixed = { b: 1, [s1]: 2, 2: 3, a: 4, 0: 5, [s2]: 6 };
Object.defineProperty(mixed, "hidden", { value: 1 });
Object.defineProperty(mixed, Symbol("hidden"), { value: 2 });
const holey = { 0: 1, 5: 2, x: 3 };
delete holey[0];
holey[3] = 4;
const sparse = { z: 1 };
sparse[100000] = 1;
sparse[3] = 2;
sparse[4294967294] = 3;
sparse[4294967295] = 4;
class WithPrivate {
    #p = 1;
    q = 2;
    [s1] = 3;
}
const deleted = { a: 1, b: 2, [s1]: 3, c: 4, [s2]: 5 };
delete deleted.b;
delete deleted[s1];
const many = {};
for (let i = 0; i < 40; ++i) {
    many["k" + i] = i;
    many[Symbol("m" + i)] = i;
    many[i * 3] = i;
}
const frozen = Object.freeze({ f: 1, [s1]: 2, 1: 3 });
const log = [];
const proxy = new Proxy(
    { t: 1 },
    {
        ownKeys(target) {
            log.push("ownKeys");
            return ["p", s1];
        },
    }
);
const cases = [
    ["mixed", mixed],
    ["holey", holey],
    ["sparse", sparse],
    ["private", new WithPrivate()],
    ["deleted", deleted],
    ["many", many],
    ["frozen", frozen],
    ["empty", {}],
    ["null prototype", Object.assign(Object.create(null), { n: 1, [s2]: 2 })],
    ["array", [1, , 3]],
    ["array with symbol", Object.assign([1], { [s1]: 2 })],
    ["function", function f(a) {}],
    ["class", class K {}],
    ["string object", new String("ab")],
    ["typed array", new Int8Array(2)],
    ["proxy", proxy],
    ["error", new Error("m")],
    [
        "arguments",
        (function () {
            return arguments;
        })(1, 2),
    ],
    ["global", globalThis],
    ["string", "ab"],
    ["number", 1],
    ["undefined", undefined],
    ["null", null],
];
for (const [name, value] of cases) {
    const results = functions.map(f => attempt(f, value));
    console.log(name, name === "global" ? results.map(r => r.length > 0) : results.join(" | "), log.join(";"));
}

// The result is a fresh array each time, and changing it leaves the object and the next result alone.
const first = ownKeys(mixed);
first.push("x");
first[0] = "changed";
console.log("fresh", ownKeys(mixed) !== ownKeys(mixed), ownKeys(mixed).map(show).join(","));

// The keys follow changes of the object: new and deleted properties, new elements, and a dictionary shape.
const changing = { a: 1 };
const seen = [];
for (let i = 0; i < 60; ++i) {
    if (i === 10) changing[s1] = 1;
    if (i === 20) changing[7] = 1;
    if (i === 30) delete changing.a;
    if (i === 40) for (let j = 0; j < 100; ++j) changing["d" + j] = j;
    if (i === 50) delete changing.d50;
    seen.push(ownKeys(changing).length + ":" + symbols(changing).length + ":" + names(changing).length);
}
console.log("changing", seen.join(","));

// Collections during the calls keep the keys alive.
let total = 0;
for (let i = 0; i < 2000; ++i) {
    const object = { [i]: 1, ["k" + i]: 2, [Symbol(String(i))]: 3 };
    if (i % 500 === 0) gc();
    total += ownKeys(object).length + symbols(object).length + names(object).length;
}
console.log("gc", total);

// The helpers take these calls without declining.
function expectFastPaths(name, f, makeArguments) {
    jit.prepare(f);
    for (const argument of makeArguments()) f(argument);
    jit.compile(f);
    const discards = jit.discardCount(f);
    const judged = jit.isCompiled(f) || discards === 0;
    const declined = [];
    for (const argument of makeArguments()) {
        const declines = jit.helperDeclineCount();
        const exits = jit.exitCount(f);
        f(argument);
        if (
            jit.enabled &&
            !jit.forcesExits &&
            judged &&
            jit.discardCount(f) === discards &&
            (!jit.isCompiled(f) || jit.exitCount(f) !== exits || jit.helperDeclineCount() !== declines)
        )
            declined.push(name + "(" + attempt(names, argument) + ")");
    }
    console.log(name, declined.length === 0 ? "fast" : "declined for " + declined.join(" | "));
}
const makeObjects = () => [{ a: 1 }, { [s1]: 1 }, { 0: 1, 2: 2, b: 3, [s2]: 4 }, Object.create(null), holey];
expectFastPaths("Reflect.ownKeys", object => Reflect.ownKeys(object), makeObjects);
expectFastPaths("Object.getOwnPropertySymbols", object => Object.getOwnPropertySymbols(object), makeObjects);
expectFastPaths("Object.getOwnPropertyNames", object => Object.getOwnPropertyNames(object), makeObjects);
