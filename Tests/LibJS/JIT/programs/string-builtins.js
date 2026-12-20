// Compiled code computes calls of String builtins inline or through runtime helpers for common arguments. Its results
// must be the interpreter's for every argument, and other arguments, other argument counts, sites that saw several
// callees and replaced functions take the slow path.

const show = value => (typeof value === "string" ? JSON.stringify(value) : Object.is(value, -0) ? "-0" : String(value));

let conversions = 0;
const counted = {
    valueOf() {
        ++conversions;
        return 66;
    },
};

const numbers = [
    0,
    -0,
    1,
    -1,
    65,
    127,
    128,
    255,
    0xd800,
    0xdc00,
    0xffff,
    0x10000,
    0x1f600,
    0x10ffff,
    0x110000,
    2147483647,
    -2147483648,
    0.5,
    65.5,
    1e21,
    Infinity,
    -Infinity,
    NaN,
    "66",
    "x",
    true,
    null,
    undefined,
    counted,
    10n,
];

// console.log shortens long strings, so the results go out a few at a time.
function log(name, value, results) {
    console.log(name, value);
    for (let i = 0; i < results.length; i += 16) console.log(results.slice(i, i + 16).join(" "));
}

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each call warms up with int32 values, so that it is compiled for them, and then meets every input.
function check(name, f, inputs = numbers) {
    let result = "";
    for (let i = 0; i < 2000; ++i) result = f(32 + (i % 90));
    log(
        name,
        show(result),
        inputs.map(x => call(f, x))
    );
}

check("fromCodePoint", x => String.fromCodePoint(x));
check("fromCharCode", x => String.fromCharCode(x));
check("fromCodePoint()", () => String.fromCodePoint());
let evaluated = 0;
check("fromCodePoint(x, extra)", x => String.fromCodePoint(x, ++evaluated));
check("fromCodePoint or fromCharCode", x => ((x | 0) & 1 ? String.fromCodePoint : String.fromCharCode)(x));
const fromCodePointOf = x => String.fromCodePoint(x);
check("fromCodePoint before", fromCodePointOf);
const fromCodePoint = String.fromCodePoint;
String.fromCodePoint = x => "replaced " + x;
check("fromCodePoint replaced", fromCodePointOf);
String.fromCodePoint = fromCodePoint;
check("fromCodePoint restored", fromCodePointOf);

console.log("conversions", conversions, "evaluated", evaluated);
