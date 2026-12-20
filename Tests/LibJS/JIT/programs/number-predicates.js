// Compiled code computes isNaN, isFinite, Number.isNaN, Number.isFinite, Number.isInteger and Number.isSafeInteger
// inline for numbers. What they return must be the interpreter's for every number, and for values of other types,
// which the global functions convert to numbers and the others reject, also at sites that saw both.

const predicates = [isNaN, isFinite, Number.isNaN, Number.isFinite, Number.isInteger, Number.isSafeInteger];
const numbers = [
    0,
    -0,
    1,
    -1,
    7,
    2147483647,
    -2147483648,
    0.5,
    -0.5,
    2.5,
    -3.25,
    1e-300,
    5e-324,
    -5e-324,
    2 ** 31,
    2 ** 52 + 0.5,
    2 ** 53 - 1,
    -(2 ** 53 - 1),
    2 ** 53,
    -(2 ** 53),
    2 ** 53 + 2,
    1e300,
    Number.MAX_VALUE,
    -Number.MAX_VALUE,
    Infinity,
    -Infinity,
    NaN,
];
const others = ["12", "x", "", " 3 ", true, null, undefined, {}, [], [5], { valueOf: () => 2.5 }, 10n, Symbol()];

function call(f, value) {
    try {
        return f(value) ? "1" : "0";
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

for (const predicate of predicates) {
    // NB: Each predicate gets a site of its own.
    const site = new Function("predicate", "value", "return predicate(value);").bind(null, predicate);
    const int32Site = new Function("predicate", "value", "return predicate(value | 0);").bind(null, predicate);
    let warm = 0;
    for (let i = 0; i < 2000; ++i) warm += site(numbers[i % numbers.length]) + int32Site(i);
    console.log(predicate.name, warm, numbers.map(number => call(site, number)).join(""));
    console.log(predicate.name, "int32", numbers.map(number => call(int32Site, number)).join(""));
    console.log(predicate.name, "others", others.map(other => call(site, other)).join(" "));
    console.log(predicate.name, "after others", numbers.map(number => call(site, number)).join(""));
}

// Sites that see numbers and other values alike.
const mixed = [...numbers, ...others];
for (const predicate of predicates) {
    const site = new Function("predicate", "value", "return predicate(value);").bind(null, predicate);
    let warm = "";
    for (let i = 0; i < 2000; ++i) warm += call(site, mixed[i % mixed.length]);
    console.log(predicate.name, "mixed", warm.length, mixed.map(value => call(site, value)).join(" "));
}
