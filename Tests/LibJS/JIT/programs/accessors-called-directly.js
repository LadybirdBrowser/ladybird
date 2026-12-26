// Accessors whose functions compiled code does not inline, as they are too large: it calls them directly. They must
// see their receiver and argument, throw into the frame of the access, show it in their stack traces, leave compiled
// code and come back, and no longer be called once they are replaced.
"use strict";

const log = [];

// Statements that never run, which make a function too large to inline.
let padding = "";
for (let i = 0; i < 300; ++i) padding += "this.never = this.never * " + (i + 2) + " + " + i + ";";
padding = "if (this.base < 0) {" + padding + "}";

const makeClass = new Function(
    "extra",
    `return class {
        constructor(base) { if (extra) this.extra = extra; this.base = base; this.stored = 0; }
        get value() { ${padding} return this.base * 2; }
        set value(value) { ${padding} this.stored += value; return "ignored"; }
        get thrower() { ${padding} if (this.base === 13) throw new Error("get " + this.base); return this.base; }
        set thrower(value) { ${padding} if (value === 13) throw new Error("set " + value); this.stored = value; }
        get mixed() { ${padding} return this.base + 0.5; }
        get lines() { ${padding} return new Error().stack.split("\\n").slice(1, 4).map(line => line.trim().split(" ")[1]).join(">"); }
        get below() { ${padding} return this.base > 0 ? new this.constructor(this.base - 1).below + 1 : 0; }
        get endless() { ${padding} return this.endless; }
    };`
);
const A = makeClass(0);
const B = makeClass(1);
const C = makeClass(2);

function sum(objects) {
    let total = 0;
    for (const o of objects) total += o.value;
    return total;
}
function store(objects) {
    let last;
    for (let i = 0; i < objects.length; ++i) last = objects[i].value = i;
    return last;
}
function catching(o, value) {
    let where = "start";
    try {
        where = "get";
        const got = o.thrower;
        where = "set";
        o.thrower = value;
        return "got " + got;
    } catch (e) {
        return where + ": " + e.message;
    }
}
const inner = o => o.value + 1;
const innerThrower = (o, value) => (o.thrower = value);
function inlined(o) {
    return inner(o) * 2;
}
function inlinedCatching(o, value) {
    let result = "none";
    try {
        result = innerThrower(o, value);
    } catch (e) {
        result = e.message;
    }
    return result;
}
function mixed(o) {
    return o.mixed;
}
function lines(o) {
    return o.lines;
}
const innerLines = o => o.lines;
function inlinedLines(o) {
    return innerLines(o);
}

const one = [new A(1), new A(2), new A(3)];
const many = [new A(1), new B(2), new C(3), { value: 4 }];
let total = 0;
for (let i = 0; i < 2000; ++i) {
    total += sum(one) + sum(many) + store(one) + store(many);
    total += inlined(one[i % 3]) + inlined(many[i % 4]);
}
log.push("total " + total + " stored " + one.concat(many).map(o => o.stored));

const outcomes = new Map();
const throwers = [new A(1), new A(13), new B(13), new B(2)];
for (let i = 0; i < 4000; ++i) {
    for (const outcome of [catching(throwers[i % 4], i % 14), "inlined " + inlinedCatching(throwers[i % 4], i % 14)])
        outcomes.set(outcome, (outcomes.get(outcome) ?? 0) + 1);
}
log.push([...outcomes].map(([outcome, count]) => outcome + " x" + count).join(", "));

// A getter that leaves its compiled code, as what it reads changes its type.
let mixedTotal = 0;
for (let i = 0; i < 3000; ++i) mixedTotal += mixed(one[0]);
one[0].base = "text";
log.push("mixed " + mixedTotal + " " + mixed(one[0]));
one[0].base = 1;

let trace = "";
let inlinedTrace = "";
for (let i = 0; i < 2000; ++i) {
    trace = lines(one[i % 3]);
    inlinedTrace = inlinedLines(one[i % 3]);
}
log.push(trace + " " + inlinedTrace);

for (let i = 0; i < 200; ++i) total = new A(40).below;
log.push("below " + total);
try {
    new A(1).endless;
    log.push("endless getter returned");
} catch (e) {
    log.push("endless getter: " + e.constructor.name);
}

// Sloppy functions, with their arguments object.
const sloppy = new Function(
    `return {
        base: 5,
        get value() { ${padding} return this.base + arguments.length; },
        set value(value) { ${padding} this.stored = arguments.length + arguments[0]; },
    };`
)();
for (let i = 0; i < 3000; ++i) {
    total = sum([sloppy]);
    store([sloppy]);
}
log.push("sloppy " + total + " " + sloppy.stored);

// Another accessor in the place of the one that was called.
Object.defineProperty(A.prototype, "value", {
    get() {
        return "replaced";
    },
    set(value) {
        this.stored = "replaced " + value;
    },
});
log.push(sum(one) + " " + store(one) + " " + one[2].stored);
delete B.prototype.value;
log.push(String(sum(many)));

for (const line of log) print(line);
