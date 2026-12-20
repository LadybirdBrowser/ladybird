// Compiled code takes the last element of packed arrays inline for Array.prototype.pop, and calls the builtin where it
// gives memory back. What the pops see must be the interpreter's for arrays of every kind, for large arrays whose
// elements shrink, and when the arrays or their prototypes change.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    if (typeof value === "object" && value !== null) return "object";
    return String(value);
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each function warms up on small arrays, so that it is compiled, and then meets the cases below.
function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += call(f, warmUp(i)).length;
    return (...args) => console.log(name, sum, call(f, ...args));
}

const popOnce = array => [array.pop(), array.length, array];
const popTwice = array => [array.pop(), array.pop(1, 2), array.length, array];
const drain = array => {
    let sum = 0;
    let count = 0;
    while (array.length) {
        const value = array.pop();
        sum += typeof value === "number" ? value : 1000;
        ++count;
    }
    return [sum, count, array.pop(), array.length];
};
// Reads after a pop in the same function see the new length, the elements that are left, and no popped element.
const popAndRead = array => {
    const stale = array.length - 1;
    const value = array.pop();
    return [value, array.length, array[array.length - 1], array[stale]];
};
const popAndReadInLoop = array => {
    const seen = [];
    for (let stale = array.length - 1; stale >= 0; --stale) {
        const value = array.pop();
        seen.push(value, array.length, array[array.length - 1], array[stale]);
    }
    return seen;
};
const small = i => [i, "a", { i }, 1.5];

const cases = () => [
    ["empty", []],
    ["one", [7]],
    ["packed", [1, 2, 3]],
    ["doubles", [1.5, 2.5]],
    ["trailing hole", [1, 2, ,]],
    ["holes", [, , 3, ,]],
    ["new Array", new Array(3)],
    ["grown length", Object.assign([1, 2], { length: 4 })],
    ["length only", Object.assign([], { length: 2 })],
    ["frozen", Object.freeze([1, 2])],
    ["sealed", Object.seal([1, 2])],
    ["not extensible", Object.preventExtensions([1, 2, 3])],
    ["read-only length", Object.defineProperty([1, 2], "length", { writable: false })],
    ["accessor element", Object.defineProperty([1, 2], 1, { get: () => "got", configurable: true })],
    ["subclass", Object.setPrototypeOf([1, 2], Object.create(Array.prototype))],
    ["named property", Object.assign([1, 2], { name: "x" })],
    ["array-like", { length: 2, 0: "a", 1: "b" }],
    ["string", "ab"],
    ["undefined", undefined],
];

const loops = [
    check("pop once", popOnce, small),
    check("pop twice", popTwice, small),
    check("drain", drain, small),
    check("pop and read", popAndRead, small),
    check("pop and read in a loop", popAndReadInLoop, small),
];
const run = when => {
    for (const loop of loops) for (const [name, array] of cases()) loop(array);
    console.log("after", when);
};
run("warming up");

// Large arrays shrink their elements once a third of them or less is in use.
const large = length => Array.from({ length }, (_, i) => i);
for (const length of [1024, 1025, 1100, 3000, 5000]) {
    const array = large(length);
    for (let i = 0; i < length; i += 300) array.push(i);
    const values = [];
    while (array.length > 10) values.push(popOnce(array)[0]);
    array.push("again");
    console.log(
        "large",
        length,
        values.length,
        values.reduce((a, b) => a + b, 0),
        show(array)
    );
}

// Prototype elements show through holes and missing elements.
Array.prototype[1] = "proto";
run("an element of Array.prototype");
delete Array.prototype[1];
Object.prototype[0] = "object proto";
run("an element of Object.prototype");
delete Object.prototype[0];
run("deleting them");

const pop = Array.prototype.pop;
Array.prototype.pop = function () {
    return "replaced " + show(pop.call(this));
};
run("replacing pop");
Array.prototype.pop = pop;
run("restoring pop");
