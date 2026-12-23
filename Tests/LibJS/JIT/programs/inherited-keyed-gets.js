// Keyed gets of properties that objects inherit from their prototypes, through the access's own cache and the VM's
// keyed cache. They must see changes to the prototype chain, shadowing own properties, getters, deleted and replaced
// properties, and receivers that answer for a key before their prototype does.

const log = [];

function read(o, key) {
    return o[key];
}

// The results in order, as "outcome xCount" for each run of equal ones, so that a wrong result in any iteration
// changes the output.
function runs(results) {
    const out = [];
    for (const result of results) {
        const last = out[out.length - 1];
        if (last !== undefined && last.result === result) ++last.count;
        else out.push({ result, count: 1 });
    }
    return out.map(({ result, count }) => `${String(result)} x${count}`).join(", ");
}

// Data properties of a class prototype, read through a cache that sees few shapes.
class Base {
    constructor(i) {
        this.id = i;
    }
}
Base.prototype.kind = "base";
Base.prototype.size = 3;
const objects = [];
for (let i = 0; i < 8; ++i) objects.push(new Base(i));
const keys = ["kind", "size", "id"];
let text = "";
for (let round = 0; round < 40; ++round) {
    const o = objects[round % objects.length];
    // Changes to the prototype and its chain while the code runs.
    if (round === 15) Base.prototype.size = 4;
    if (round === 20) objects[3].kind = "own";
    if (round === 25) delete Base.prototype.kind;
    if (round === 30) Object.setPrototypeOf(Base.prototype, { kind: "grand" });
    if (round === 35) Object.defineProperty(Base.prototype, "size", { get: () => "getter" });
    text += keys.map(key => String(read(o, key))).join("/") + " ";
}
log.push("class " + text);

// Inherited keyed reads over many shapes, which go through the VM's keyed cache.
const proto = { a: 1, b: 2 };
const many = [];
for (let i = 0; i < 64; ++i) {
    const o = Object.create(proto);
    o["own" + i] = i;
    many.push(o);
}
const manyResults = { a: [], b: [], c: [] };
for (let round = 0; round < 600; ++round) {
    if (round === 300) proto.a = 10;
    if (round === 400) Object.setPrototypeOf(proto, { c: 5 });
    if (round === 500) many[7].b = 100;
    const o = many[round % many.length];
    for (const key of ["a", "b", "c"]) manyResults[key].push(read(o, key));
}
for (const key of ["a", "b", "c"]) log.push(`many ${key}: ${runs(manyResults[key])}`);

// Getters found in a prototype by key see the receiver.
class Point {
    constructor(x) {
        this.x = x;
    }
    get double() {
        return this.x * 2;
    }
}
const doubles = [];
for (let i = 0; i < 60; ++i) doubles.push(String(read(new Point(i), "double")));
log.push("getters " + doubles.join(","));

// Arrays and functions answer for "length", "name" and "prototype" before their prototypes do, unlike plain objects
// with the same prototypes.
const arrayLike = Object.create(Array.prototype);
const functionLike = Object.create(Function.prototype);
// Typed arrays answer for canonical numeric strings like "-1" before their prototypes do.
Object.defineProperty(Int8Array.prototype, "-1", { value: "inherited" });
const typedLike = Object.create(Int8Array.prototype);
const exotic = {
    "typedLike[-1]": () => read(typedLike, "-1"),
    "Int8Array[-1]": () => read(new Int8Array(1), "-1"),
    "arrayLike.length": () => read(arrayLike, "length"),
    "[1, 2].length": () => read([1, 2], "length"),
    "functionLike.prototype": () => typeof read(functionLike, "prototype"),
    "function.prototype": () => typeof read(function () {}, "prototype"),
    "functionLike.name": () => JSON.stringify(read(functionLike, "name")),
    "read.name": () => JSON.stringify(read(read, "name")),
    "Int8Array.subarray": () => typeof read(new Int8Array(1), "subarray"),
};
const exoticResults = {};
for (const name in exotic) exoticResults[name] = [];
for (let i = 0; i < 20; ++i) {
    for (const name in exotic) exoticResults[name].push(exotic[name]());
}
for (const name in exotic) log.push(`exotic ${name}: ${runs(exoticResults[name])}`);

for (const line of log) print(line);
