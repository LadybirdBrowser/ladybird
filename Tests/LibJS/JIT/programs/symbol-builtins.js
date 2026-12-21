// Compiled code makes symbols for Symbol(description) and the strings of Symbol.prototype.toString through runtime
// helpers. Its results must be the interpreter's for every description and receiver, and replaced functions and other
// values take the slow path.

function show(f) {
    try {
        const value = f();
        return typeof value === "symbol" ? "symbol " + String(value.description) : String(value);
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let conversions = 0;
const counted = {
    toString() {
        ++conversions;
        return "ob";
    },
};
const descriptions = ["", "a", "\u00e9", undefined, null, 1.5, true, counted, Symbol("s"), {}];

function make(description) {
    return Symbol(description);
}
for (let i = 0; i < 2000; ++i) make(i % 2 ? "x" : undefined);
console.log("Symbol", descriptions.map(d => show(() => make(d))).join(" "), "conversions", conversions);

function makeAbsent() {
    return Symbol();
}
for (let i = 0; i < 2000; ++i) makeAbsent();
console.log(
    "Symbol()",
    show(makeAbsent),
    show(() => Symbol(undefined, "extra"))
);

// Every call makes a new symbol, also two calls of one compiled function with the same description.
function twoSymbols(description) {
    const a = Symbol(description);
    const b = Symbol(description);
    return a === b;
}
let same = false;
for (let i = 0; i < 2000; ++i) same = same || twoSymbols("d");
console.log("unique", same, twoSymbols("e"));

// Constructing Symbol throws.
function construct(C) {
    return new C("c");
}
for (let i = 0; i < 2000; ++i) construct(Object);
console.log(
    "new Symbol",
    show(() => construct(Symbol))
);

function describe(value) {
    return value.toString();
}
for (let i = 0; i < 2000; ++i) describe(Symbol(i % 2 ? "x" : undefined));
const receivers = [
    Symbol(),
    Symbol(""),
    Symbol("abc"),
    Symbol.iterator,
    Symbol.for("registered"),
    Object(Symbol("boxed")),
];
console.log("toString", receivers.map(r => show(() => describe(r))).join(" "));
const toString = Symbol.prototype.toString;
function describeCall(value) {
    return toString.call(value);
}
for (let i = 0; i < 2000; ++i) describeCall(Symbol("y"));
console.log(
    "toString.call",
    [Symbol("z"), Object(Symbol("w")), "s", 1, null, undefined, {}].map(r => show(() => describeCall(r))).join(" ")
);

// Replacing the functions inside compiled code takes the slow path. The symbol comes from the original function, so
// that its toString is the replaced one also after Symbol itself is replaced.
const originalSymbol = Symbol;
function replacing(i) {
    if (i === 1500) Symbol.prototype.toString = () => "replaced toString";
    if (i === 1750) globalThis.Symbol = () => "replaced Symbol";
    return originalSymbol("r").toString() + " / " + String(Symbol("r"));
}
const replaced = [];
for (let i = 0; i < 2000; ++i) {
    const result = replacing(i);
    if (i === 1499 || i === 1500 || i === 1749 || i === 1750 || i === 1999) replaced.push(result);
}
for (const result of replaced) console.log("replaced", result);
