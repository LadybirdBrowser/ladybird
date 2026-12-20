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

// String.prototype.substr of int32 positions and lengths, and of everything else.
const strings = ["", "a", "hello", "h\u00e9llo w\u00f6rld", "\ud83d\ude00x\ud83d\ude00", "the quick brown fox"];
const positions = [
    0,
    1,
    2,
    -1,
    -3,
    5,
    100,
    -100,
    2147483647,
    -2147483648,
    1.5,
    -0.5,
    NaN,
    Infinity,
    -Infinity,
    "2",
    null,
    undefined,
    counted,
];
function checkSubstr(name, f) {
    let result = "";
    for (let i = 0; i < 2000; ++i) result = f(strings[i % strings.length], (i % 7) - 3, i % 5);
    const results = [];
    for (const string of strings)
        for (const start of positions) for (const length of positions) results.push(call(f, string, start, length));
    log(name, show(result), results);
}
checkSubstr("substr", (s, start, length) => s.substr(start, length));
checkSubstr("substr(start)", (s, start) => s.substr(start));
checkSubstr("substr()", s => s.substr());
checkSubstr("substr(start, length, extra)", (s, start, length) => s.substr(start, length, ++evaluated));
checkSubstr("substr of objects", (s, start, length) =>
    String.prototype.substr.call(s.length & 1 ? new String(s) : s, start, length)
);
checkSubstr("substr or substring", (s, start, length) =>
    (s.length & 1 ? s.substr : s.substring).call(s, start, length)
);
const substrOf = (s, start, length) => s.substr(start, length);
checkSubstr("substr before", substrOf);
const substr = String.prototype.substr;
String.prototype.substr = function (start, length) {
    return "replaced " + start + " " + length;
};
checkSubstr("substr replaced", substrOf);
String.prototype.substr = substr;
checkSubstr("substr restored", substrOf);

// String.prototype.at of int32 indices, which count from the end of the string where they are negative.
function checkAt(name, f) {
    let result = "";
    for (let i = 0; i < 2000; ++i) result = f(strings[i % strings.length], (i % 13) - 6);
    const results = [];
    for (const string of strings) for (const index of positions) results.push(call(f, string, index));
    log(name, show(result), results);
}
checkAt("at", (s, index) => s.at(index));
checkAt("at()", s => s.at());
checkAt("at(index, extra)", (s, index) => s.at(index, ++evaluated));
checkAt("at of objects", (s, index) => String.prototype.at.call(s.length & 1 ? new String(s) : s, index));
checkAt("at or charAt", (s, index) => (s.length & 1 ? s.at : s.charAt).call(s, index));
const atOf = (s, index) => s.at(index);
checkAt("at before", atOf);
const at = String.prototype.at;
String.prototype.at = function (index) {
    return "replaced " + index;
};
checkAt("at replaced", atOf);
String.prototype.at = at;
checkAt("at restored", atOf);

// new String(string) makes a String object of the realm's String.prototype, which other arguments, other argument
// counts and subclasses make too.
const describe = object =>
    typeof object === "object"
        ? `${Object.getPrototypeOf(object) === String.prototype} ${object.length} ${JSON.stringify(String(object))}`
        : show(object);
function checkNew(name, f, inputs = [...strings, ...numbers]) {
    let result;
    for (let i = 0; i < 2000; ++i) result = f(strings[i % strings.length]);
    log(
        name,
        describe(result),
        inputs.map(x => call(x => describe(f(x)), x))
    );
}
checkNew("new String", s => new String(s));
checkNew("new String()", () => new String());
checkNew("new String(s, extra)", s => new String(s, ++evaluated));
checkNew("new String of others", s => new String(s), [
    Symbol("s"),
    { toString: () => "from toString" },
    { valueOf: () => 42, toString: undefined },
    { valueOf: () => 42 },
    {
        toString: () => {
            throw new Error("from toString");
        },
    },
    [1, 2],
    null,
    undefined,
    true,
    10n,
]);
class MyString extends String {}
checkNew("new MyString", s => new MyString(s));
checkNew("new String or MyString", s => new (s.length & 1 ? String : MyString)(s));
const newString = s => new String(s);
checkNew("String before", newString);
const OriginalString = String;
globalThis.String = function (s) {
    return { replaced: s };
};
checkNew("String replaced", newString);
globalThis.String = OriginalString;
checkNew("String restored", newString);

console.log("conversions", conversions, "evaluated", evaluated);
