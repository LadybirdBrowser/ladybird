// Compiled code calls Number.prototype.toFixed, toPrecision and toExponential through runtime helpers. Their results
// must be the interpreter's for every receiver and digit count, and other receivers, digit counts that convert,
// digit counts out of range and replaced functions take the slow path.

const show = value => (typeof value === "string" ? JSON.stringify(value) : String(value));

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let conversions = 0;
const counted = {
    valueOf() {
        ++conversions;
        return 3;
    },
};

const numbers = [
    0,
    -0,
    1,
    -1,
    0.5,
    1.005,
    1.25,
    123.456,
    -0.000123,
    0.1 + 0.2,
    1e-7,
    123456789,
    2 ** 53 + 2,
    1e21,
    -1.5e22,
    5e-324,
    1.7976931348623157e308,
    999.9999,
    9.5,
    0.00001,
    NaN,
    Infinity,
    -Infinity,
];
const receivers = [new Number(2.5), "1.5", null, undefined, true, counted, Symbol("s"), {}];
const digitCounts = [
    undefined,
    0,
    1,
    2,
    5,
    15,
    20,
    21,
    25,
    50,
    100,
    101,
    -1,
    2.7,
    -0.5,
    NaN,
    Infinity,
    "3",
    null,
    true,
    counted,
];

// Each function warms up with numbers and int32 digit counts, so that it is compiled for them, and then meets every
// number with every digit count, and every other receiver.
function check(name, f, warmup = [1.5, 2]) {
    let result;
    for (let i = 0; i < 2000; ++i) result = f(warmup[i % warmup.length], 1 + (i % 4));
    console.log(name, show(result));
    for (const digits of digitCounts) console.log(" ", show(digits), numbers.map(x => call(f, x, digits)).join(" "));
    console.log("  receivers", receivers.map(x => call(f, x, 2)).join(" "), "conversions", conversions);
}

check("toFixed", (x, digits) => x.toFixed(digits));
check("toPrecision", (x, digits) => x.toPrecision(digits));
check("toExponential", (x, digits) => x.toExponential(digits));
check("toFixed()", x => x.toFixed());
check("toPrecision()", x => x.toPrecision());
check("toExponential()", x => x.toExponential());
check("toFixed.call", (x, digits) => Number.prototype.toFixed.call(x, digits));
check("toPrecision.call", (x, digits) => Number.prototype.toPrecision.call(x, digits));
check("toExponential.call", (x, digits) => Number.prototype.toExponential.call(x, digits));
check("toFixed with extra arguments", (x, digits) => x.toFixed(digits, counted));
check(
    "int32 receivers",
    (x, digits) => x.toFixed(digits) + x.toPrecision(digits + 1) + x.toExponential(digits),
    [3, 7]
);

// Digit counts that the code met first as doubles, then as int32 values, and receivers that change kind.
function changing(x, digits) {
    return x.toFixed(digits) + "|" + x.toPrecision(digits + 1) + "|" + x.toExponential(digits);
}
let changed = "";
for (let i = 0; i < 2000; ++i) changed = changing(i * 0.75, 1.5);
console.log("doubles first", changed);
for (let i = 0; i < 2000; ++i) changed = changing(i, i % 7);
console.log("int32 later", changed);
for (let i = 0; i < 20; ++i) changed = changing(new Number(i / 8), 3);
console.log("Number objects later", changed);

// A site keeps its fast path after rare inputs.
function fixedLoop(values, digits) {
    let total = "";
    for (const value of values) total += value.toFixed(digits) + ",";
    return total;
}
for (let i = 0; i < 200; ++i) fixedLoop([1.5, 2.25], 1);
console.log("rare digit count", call(fixedLoop, [1.5, 2.25], 101), call(fixedLoop, [1.5], "2"));
console.log("rare receivers", call(fixedLoop, [1.5, new Number(3), "4"], 1), fixedLoop([0.125, 7], 2));

// Replacing a builtin inside compiled code takes the slow path.
function replacing(name, f, replacement) {
    const original = Number.prototype[name];
    let result = "";
    for (let i = 0; i < 2000; ++i) {
        if (i === 1500) Number.prototype[name] = replacement;
        result = f(i);
    }
    Number.prototype[name] = original;
    console.log("replaced", name, show(result));
}
replacing(
    "toFixed",
    i => (i / 4).toFixed(2),
    () => "replaced"
);
replacing(
    "toPrecision",
    i => (i / 4).toPrecision(2),
    () => "replaced"
);
replacing(
    "toExponential",
    i => (i / 4).toExponential(2),
    () => "replaced"
);
