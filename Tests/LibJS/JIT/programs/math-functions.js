// Compiled code computes the Math functions it knows inline or through the runtime's functions of doubles. Their
// results must be the interpreter's for int32 values, doubles and the edge values, and arguments that are no numbers,
// calls with other argument counts, sites that saw several callees and replaced functions take the slow path.

const show = value => (Object.is(value, -0) ? "-0" : String(value));
const add = (sum, value) => (typeof value === "number" ? sum + value : sum + 1);

let conversions = 0;
const counted = {
    valueOf() {
        ++conversions;
        return 0.25;
    },
};

const inputs = [
    0,
    -0,
    1,
    -1,
    2,
    -2,
    7,
    -7,
    0.25,
    -0.25,
    0.5,
    -0.5,
    0.75,
    -0.75,
    1.5,
    -1.5,
    2.5,
    -2.5,
    3.7,
    -3.7,
    1e-300,
    -1e-300,
    1e300,
    -1e300,
    3.4028235677973366e38,
    1.401298464324817e-45,
    2147483647,
    -2147483648,
    2147483648,
    4294967295,
    4294967296,
    -4294967297,
    4503599627370495.5,
    9007199254740993,
    Infinity,
    -Infinity,
    NaN,
    "0.5",
    "x",
    true,
    null,
    undefined,
    counted,
    10n,
];

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Each function warms up with doubles and int32 values, so that its call is compiled for numbers, and then meets every
// input.
function check(name, f) {
    let sum = 0;
    for (let i = 0; i < 2000; ++i) sum = add(add(sum, f(((i % 41) - 20) * 0.0625)), f((i % 9) - 4));
    const results = inputs.map(x => call(f, x));
    console.log(name, show(sum), results.join(" "));
}

check("acos", x => Math.acos(x));
check("acosh", x => Math.acosh(x));
check("asin", x => Math.asin(x));
check("asinh", x => Math.asinh(x));
check("atan", x => Math.atan(x));
check("atanh", x => Math.atanh(x));
check("cbrt", x => Math.cbrt(x));
check("cosh", x => Math.cosh(x));
check("expm1", x => Math.expm1(x));
check("log1p", x => Math.log1p(x));
check("log10", x => Math.log10(x));
check("log2", x => Math.log2(x));
check("sinh", x => Math.sinh(x));
check("tanh", x => Math.tanh(x));
check("trunc", x => Math.trunc(x));
check("sign", x => Math.sign(x));
check("clz32", x => Math.clz32(x));
check("fround", x => Math.fround(x));
check("f16round", x => Math.f16round(x));

// Math.f16round rounds once, to the nearest half: ties go to the even half, magnitudes from 65520 up overflow, and
// subnormal halves are multiples of 2^-24. A double just above a tie between two halves rounds up, which rounding
// through a float would not do.
const halfEdges = [
    65504,
    65519.99,
    65520,
    -65520,
    65536,
    2 ** -14,
    2 ** -14 * (1 - 2 ** -11),
    2 ** -24,
    2 ** -25,
    -(2 ** -25),
    2 ** -25 * 1.0000001,
    2 ** -24 * 1.5,
    2 ** -24 * 2.5,
    2049,
    2051,
    1 + 2 ** -11,
    1 + 3 * 2 ** -11,
    1 + 2 ** -11 + 2 ** -25,
    1 + 2 ** -11 - 2 ** -40,
    5e-324,
    -5e-324,
    1.7976931348623157e308,
    0.1,
    1 / 3,
];
function f16Edges(values) {
    const results = [];
    for (const value of values) results.push(show(Math.f16round(value)));
    return results.join(" ");
}
for (let i = 0; i < 300; ++i) f16Edges([i * 0.37, -i]);
console.log("f16round edges", f16Edges(halfEdges));

// Math.atan2 takes two numbers.
function checkBinary(name, f) {
    let sum = 0;
    for (let i = 0; i < 2000; ++i) sum = add(sum, f(((i % 41) - 20) * 0.0625, (i % 7) - 3));
    const results = [];
    for (const y of inputs)
        for (const x of [0, -0, 1, -1, 0.5, Infinity, -Infinity, NaN, "2", counted]) results.push(call(f, y, x));
    console.log(name, show(sum), results.join(" "));
}

checkBinary("atan2", (y, x) => Math.atan2(y, x));
checkBinary("hypot", (y, x) => Math.hypot(y, x));
checkBinary("hypot of three", (y, x) => Math.hypot(y, x, y));
checkBinary("hypot of four", (y, x) => Math.hypot(x, y, -x, 0.5));

// Math.hypot returns Infinity for any infinite number, then NaN for any NaN, even where the numbers before overflow.
function hypotEdges(a, b, c, d) {
    return [Math.hypot(a, b), Math.hypot(a, b, c), Math.hypot(a, b, c, d)].map(show).join(" ");
}
for (let i = 0; i < 300; ++i) hypotEdges(i, 0.5, -i, 3);
for (const [a, b, c, d] of [
    [1e308, 1e308, NaN, 1],
    [1e308, 1e308, 1e308, NaN],
    [NaN, 1, 2, Infinity],
    [NaN, -Infinity, NaN, NaN],
    [-0, -0, -0, -0],
    [3, 4, 12, 84],
    [1e-310, 1e-310, 1e-310, 1e-310],
    [1e200, 1e200, 1e200, -1e200],
])
    console.log("hypot edges", hypotEdges(a, b, c, d));

// Calls with other argument counts call the function itself, which reads the missing ones as undefined and evaluates
// the extra ones.
let evaluated = 0;
const extra = () => ++evaluated;
check("acos()", () => Math.acos());
check("acos(x, extra)", x => Math.acos(x, extra()));
check("atan2(y)", y => Math.atan2(y));
check("atan2(y, x, extra)", y => Math.atan2(y, 0.5, extra()));
check("hypot(x)", x => Math.hypot(x));
check("hypot()", () => Math.hypot());
check("hypot of five", x => Math.hypot(x, 1, 2, 3, extra()));

// A site that saw several functions tests which one it calls.
check("sinh or cosh", x => (x > 0 ? Math.sinh : Math.cosh)(x));
const several = [Math.log2, Math.log10, Math.cbrt, x => "user " + x];
check("several", x => several[Math.abs(x | 0) % several.length](x));

// A function that replaced a Math function after the code was compiled is called like any other.
const tanhOf = x => Math.tanh(x);
check("tanh before", tanhOf);
const tanh = Math.tanh;
Math.tanh = x => "replaced " + x;
check("tanh replaced", tanhOf);
Math.tanh = tanh;
check("tanh restored", tanhOf);

// A NaN that compiled code makes itself can have other bits than the NaN of a boxed value. The functions computed
// inline pass such a NaN on, and their results are numbers all the same.
const kind = value => typeof value + " " + show(value);
check("sign(x - x)", x => kind(Math.sign(x - x)));
check("trunc(x - x)", x => kind(Math.trunc(x - x)));
check("fround(x - x)", x => kind(Math.fround(x - x)));
check("sign(x * 0)", x => kind(Math.sign(x * 0)));
check("fround(sqrt(-x * x))", x => kind(Math.fround(Math.sqrt(-x * x))));
check("f16round(x - x)", x => kind(Math.f16round(x - x)));

console.log("conversions", conversions, "evaluated", evaluated);
