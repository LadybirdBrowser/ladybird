// Compiled code allocates the objects of new Object() like those of empty object literals. They must be the objects the
// interpreter makes: plain objects that inherit from Object.prototype, which get properties like objects of literals,
// also when Object.prototype changes and when the global Object is replaced.

const describe = object =>
    [
        Object.getPrototypeOf(object) === Object.prototype,
        Object.keys(object).join("/"),
        JSON.stringify(object),
        Object.isExtensible(object),
        typeof object,
        Array.isArray(object),
    ].join(" ");

function make(i) {
    const object = new Object();
    object.x = i;
    if (i & 1) object.y = i * 2;
    return object;
}
function makeEmpty() {
    return new Object();
}

let sum = 0;
for (let i = 0; i < 2000; ++i) sum += make(i).x + Object.keys(makeEmpty()).length;
console.log("warm", sum, describe(make(3)), describe(makeEmpty()));
const literal = { x: 1 };
console.log("like a literal", Object.keys(Object.assign(make(4), literal)).join());
console.log("distinct", makeEmpty() !== makeEmpty());

let setterCalls = 0;
Object.defineProperty(Object.prototype, "y", {
    set(value) {
        ++setterCalls;
    },
    get() {
        return "inherited";
    },
    configurable: true,
});
console.log("setter", describe(make(5)), make(5).y, setterCalls);
delete Object.prototype.y;
console.log("no setter", describe(make(5)), setterCalls);

const OriginalObject = Object;
globalThis.Object = function () {
    this.replaced = true;
};
console.log("replaced", JSON.stringify(make(6)), JSON.stringify(makeEmpty()));
globalThis.Object = OriginalObject;
console.log("restored", JSON.stringify(make(7)), describe(makeEmpty()));

function ordinary() {
    return Object();
}
function callMixed(value) {
    return Object(value);
}
function constructMixed(value) {
    return new Object(value);
}
let evaluations = 0;
function extra(value) {
    return new Object(value, ++evaluations);
}
const argumentsToTest = [null, undefined, { x: 1 }, [2], false, 1, -0, NaN, "str", 2n, Symbol()];
for (let i = 0; i < 2000; ++i) {
    const value = argumentsToTest[i % argumentsToTest.length];
    const a = callMixed(value);
    const b = constructMixed(value);
    const c = extra(value);
    if (value == null) {
        if (a === b || b === c || a === c || Object.getPrototypeOf(a) !== Object.prototype) throw new Error("fresh");
    } else if (!Object.is(a.valueOf(), value) || !Object.is(b.valueOf(), value) || !Object.is(c.valueOf(), value))
        throw new Error("box");
    if (ordinary() === ordinary()) throw new Error("identity");
}
console.log("extra arguments", evaluations);
globalThis.Object = function Replacement(value) {
    return { replacement: value };
};
console.log(
    "call replaced",
    JSON.stringify(callMixed(42)),
    JSON.stringify(constructMixed(1)),
    JSON.stringify(ordinary())
);
globalThis.Object = OriginalObject;
