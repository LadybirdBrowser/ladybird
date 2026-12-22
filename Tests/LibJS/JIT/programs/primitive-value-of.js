// Number.prototype.valueOf, Boolean.prototype.valueOf and String.prototype.valueOf at monomorphic and polymorphic
// sites, called from strict and sloppy code, with primitives, wrapper objects and wrong receivers, which throw, and
// with replaced builtins.

const out = [];
function show(value) {
    if (typeof value === "object" && value !== null) return "object " + Object.prototype.toString.call(value);
    return typeof value + " " + String(Object.is(value, -0) ? "-0" : value);
}
function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return e.constructor.name;
    }
}

function sloppyValue(v) {
    return v.valueOf();
}
function strictValue(v) {
    "use strict";
    return v.valueOf();
}
function numberValue(v) {
    return Number.prototype.valueOf.call(v);
}
function booleanValue(v) {
    "use strict";
    return Boolean.prototype.valueOf.call(v);
}
function stringValue(v) {
    return String.prototype.valueOf.call(v);
}
const numberOf = Number.prototype.valueOf;
const booleanOf = Boolean.prototype.valueOf;
function borrowed(v, i) {
    v.own = i % 2 ? numberOf : booleanOf;
    return v.own();
}

const shapes = [];
for (let i = 0; i < 12; ++i) shapes.push({ ["key" + i]: i });
const warm = [1, 2.5, -0, NaN, true, false, "s", ...shapes];
let sum = 0;
for (let i = 0; i < 4000; ++i) {
    const v = warm[i % warm.length];
    const a = sloppyValue(v);
    const b = strictValue(v);
    if (typeof a === "number" && a === a) sum += a;
    if (a !== b && a === a) throw new Error("strict and sloppy differ");
    sum += numberValue(i) + (booleanValue(i % 3 === 0) ? 1 : 0) + stringValue("ab").length;
}
out.push("sum " + sum);

const receivers = [
    0,
    -0,
    1.25,
    2 ** 31,
    -(2 ** 31),
    Infinity,
    NaN,
    true,
    false,
    "",
    "text",
    new Number(7),
    new Number(-0),
    new Boolean(false),
    new String("boxed"),
    Object(1n),
    Object(Symbol.iterator),
    5n,
    Symbol("s"),
    null,
    undefined,
    {},
    [],
    Object.create(Number.prototype),
    Object.create(Boolean.prototype),
    new Proxy(new Number(3), {}),
];
for (const v of receivers) {
    out.push(
        [
            attempt(() => sloppyValue(v)),
            attempt(() => strictValue(v)),
            attempt(() => numberValue(v)),
            attempt(() => booleanValue(v)),
            attempt(() => stringValue(v)),
        ].join(" | ")
    );
}
let borrowedSum = 0;
for (let i = 0; i < 2000; ++i) borrowedSum += Number(borrowed(i % 2 ? new Number(i) : new Boolean(i % 4 === 0), i));
out.push("borrowed " + borrowedSum);
out.push(attempt(() => borrowed({}, 1)) + " | " + attempt(() => borrowed({}, 0)));

// Replaced builtins: the sites call the new functions.
Number.prototype.valueOf = function () {
    return "replaced number " + typeof this;
};
Boolean.prototype.valueOf = function () {
    "use strict";
    return "replaced boolean " + typeof this;
};
String.prototype.valueOf = function () {
    return "replaced string " + this.length;
};
for (const v of [3, 1.5, true, "xyz"]) out.push(attempt(() => sloppyValue(v)) + " | " + attempt(() => strictValue(v)));
out.push(
    attempt(() => numberValue(3)) + " | " + attempt(() => booleanValue(true)) + " | " + attempt(() => stringValue("q"))
);

for (const line of out) console.log(line);
