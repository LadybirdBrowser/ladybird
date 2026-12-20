// Compiled code takes parseInt of int32 values in radix 10 as the values themselves, of doubles that ToString writes
// without an exponent as their truncations, and of strings through the runtime. Its results must be the
// interpreter's for every argument and radix, and arguments it does not take, other argument counts, sites that saw
// several callees and replaced functions take the slow path.

const show = value => (Object.is(value, -0) ? "-0" : String(value));

let conversions = 0;
const counted = {
    toString() {
        ++conversions;
        return "12";
    },
};
const radixObject = {
    valueOf() {
        ++conversions;
        return 16;
    },
};

let rope = "";
for (let i = 0; i < 6; ++i) rope += String(i);

const inputs = [
    0,
    -0,
    1,
    -1,
    42,
    -42,
    2147483647,
    -2147483648,
    0.5,
    -0.5,
    0.9999999999999999,
    -0.9999999999999999,
    1.5,
    -1.5,
    3.7,
    -3.7,
    1e-6,
    -1e-6,
    9.99e-7,
    -9.99e-7,
    1e-7,
    0.0000001234,
    123456.789,
    2147483648.5,
    -2147483649.5,
    4503599627370495.5,
    9007199254740993,
    1.2345678901234568e20,
    999999999999999900000,
    1e21,
    -1e21,
    1.7976931348623157e308,
    5e-324,
    Infinity,
    -Infinity,
    NaN,
    "42",
    "  -42abc",
    "\t\n 17",
    "+0x1F",
    "0x",
    "0b11",
    "-0",
    "",
    "   ",
    "1e3",
    "12345678901234567890123",
    "zz",
    "Infinity",
    "\u0661\u0662",
    rope,
    true,
    null,
    undefined,
    counted,
    10n,
    Symbol("s"),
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

// Each call warms up with int32 values, doubles and strings, so that it is compiled for all of them, and then meets
// every input.
function check(name, f) {
    let sum = 0;
    for (let i = 0; i < 2000; ++i) {
        sum += f((i % 41) - 20) + f(((i % 41) - 20) * 0.375) + f(String(i % 300));
        if (sum !== sum) sum = 0;
    }
    const results = inputs.map(x => call(f, x));
    log(name, show(sum), results);
}

check("parseInt", x => parseInt(x));
check("Number.parseInt", x => Number.parseInt(x));
for (const radix of [10, 0, 16, 2, 36, 37, 1, -1, 10.5, "16", undefined, null, radixObject])
    check("radix " + String(radix), x => parseInt(x, radix));

// A radix that changes between calls, and one that is an argument of the function compiled.
let radices = [10, 16, 0, 8, 10];
check("changing radix", x => parseInt(x, radices[(x | 0) & 3]));
function parseWith(x, radix) {
    return parseInt(x, radix);
}
check("radix argument", x => parseWith(x, 10) * 1000 + parseWith(x, 16));

// Calls with other argument counts call the function itself, which reads the missing ones as undefined and evaluates
// the extra ones.
let evaluated = 0;
const extra = () => ++evaluated;
check("parseInt()", () => parseInt());
check("parseInt(x, 10, extra)", x => parseInt(x, 10, extra()));

// A site that saw several functions tests which one it calls, and a replaced function is called like any other.
check("parseInt or parseFloat", x => ((x | 0) & 1 ? parseInt : parseFloat)(x));
const parseOf = x => parseInt(x);
check("parseInt before", parseOf);
const original = parseInt;
globalThis.parseInt = x => (typeof x === "string" ? x.length : 1000);
check("parseInt replaced", parseOf);
globalThis.parseInt = original;
check("parseInt restored", parseOf);

console.log("conversions", conversions, "evaluated", evaluated);
