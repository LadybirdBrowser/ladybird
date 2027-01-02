// Named gets from proxies, whose `get` traps compiled code calls directly. The traps must see their target, key,
// receiver and handler, throw into the frame of the access, show it in their stack traces, and may only report what the
// target allows. Revoked proxies and other handlers, traps and values must read as they do in the interpreter.
"use strict";

const log = [];

// Statements that never run, which make a function too large to inline.
let padding = "";
for (let i = 0; i < 300; ++i) padding += "never = never * " + (i + 2) + " + " + i + ";";
padding = "let never = 0; if (this === undefined) {" + padding + "}";

function tally(counts, outcome) {
    counts.set(outcome, (counts.get(outcome) ?? 0) + 1);
}
function outcomes(counts) {
    return [...counts].map(([outcome, count]) => outcome + " x" + count).join(", ");
}

// Each site gets a function of its own, so that what one case teaches it does not change another.
const makeRead = () => new Function("o", "return o.value;");
const makeCatching = () =>
    new Function(
        "o",
        "let r = 'none'; try { r = 'got ' + o.value; } catch (e) { r = e.name + ': ' + e.message; } return r;"
    );
const makeInlined = () =>
    new Function(
        "o",
        "const read = o => o.value; let r = 'none'; try { r = 'got ' + read(o); } catch (e) { r = e.name; } return r;"
    );

// The handler and the target can change independently after a forwarded read.
for (const change of ["handler", "prototype", "receiver", "delete", "revoke"]) {
    const read = makeCatching();
    const prototype = {};
    const handler = Object.create(prototype);
    const target = { value: 1 };
    const { proxy, revoke } = Proxy.revocable(target, handler);
    const other = new Proxy({ value: 2 }, handler);
    const counts = new Map();
    for (let i = 0; i < 3000; ++i) tally(counts, read(i % 2 ? proxy : other));
    if (change === "handler") handler.get = () => "own";
    if (change === "prototype") prototype.get = () => "inherited";
    if (change === "receiver") {
        Object.defineProperty(target, "value", {
            get() {
                return this === proxy;
            },
        });
    }
    if (change === "delete") delete target.value;
    if (change === "revoke") revoke();
    log.push(change, outcomes(counts), read(proxy), read(other));
}

// A read can start missing, or find an inherited property. Both depend on the target's prototype chain.
for (const prototype of [{}, { value: 1 }]) {
    const read = makeRead();
    const proxy = new Proxy(Object.create(prototype), {});
    for (let i = 0; i < 3000; ++i) read(proxy);
    prototype.value = 2;
    log.push(read(proxy));
    delete prototype.value;
    log.push(read(proxy));
}

// What the trap gets.
{
    const read = makeRead();
    const counts = new Map();
    const handler = {
        tag: "handler",
        get(target, key, receiver) {
            return [target.tag, key, receiver === proxy, this.tag, arguments.length].join("/");
        },
    };
    const proxy = new Proxy({ tag: "target" }, handler);
    for (let i = 0; i < 3000; ++i) tally(counts, read(proxy));
    log.push(outcomes(counts));
}

// A trap that is too large to inline and changes its arguments, for targets that share it.
{
    const read = makeRead();
    const handler = {
        get: new Function(
            "target",
            "key",
            "receiver",
            padding + "const v = target[key]; target = key = receiver = null; return v;"
        ),
    };
    const proxies = [1, 2, 3].map(value => new Proxy({ value }, handler));
    let sum = 0;
    for (let i = 0; i < 3000; ++i) sum += read(proxies[i % 3]);
    log.push("sum " + sum);

    // Other bases at the same site: a revoked proxy, a proxy with another handler, objects and primitives.
    const { proxy, revoke } = Proxy.revocable({ value: 5 }, handler);
    log.push(read(proxy));
    revoke();
    const catching = makeCatching();
    for (let i = 0; i < 3000; ++i) catching(proxies[i % 3]);
    const others = [
        proxy,
        new Proxy({ value: 6 }, { get: () => "other" }),
        new Proxy({ value: 7 }, {}),
        { value: 8 },
        "text",
        null,
    ];
    for (const other of others) log.push(catching(other));

    // Another trap in the handler, an accessor, and none.
    handler.get = () => "replaced";
    log.push(catching(proxies[0]));
    Object.defineProperty(handler, "get", { get: () => () => "from an accessor", configurable: true });
    log.push(catching(proxies[0]));
    delete handler.get;
    log.push(catching(proxies[0]));
}

// Handlers of classes that inherit the trap, which share sites: each is the this value of its own trap calls.
{
    const makeClasses = new Function(
        `class Base {
            constructor(tag) { this.tag = tag; }
            get(target, key, receiver) { ${padding} return this.tag + Reflect.get(target, key, receiver); }
        }
        return [Base, class Mutable extends Base {}, class Readonly extends Base { constructor(tag) { super(tag); this.readonly = true; } }];`
    );
    const [Base, Mutable, Readonly] = makeClasses();
    const first = new Mutable("m");
    const same = [first, new Mutable("n"), new Mutable("o")].map((handler, i) => new Proxy({ value: i }, handler));
    const mixed = [...same, new Proxy({ value: 3 }, new Readonly("r"))];
    const readSame = makeRead();
    const readMixed = makeRead();
    const readInlined = makeInlined();
    const counts = new Map();
    const round = () => {
        for (let i = 0; i < 3000; ++i) {
            tally(counts, readSame(same[i % 3]));
            tally(counts, readMixed(mixed[i % 4]));
            tally(counts, readInlined(same[i % 3]));
        }
        log.push(outcomes(counts));
        counts.clear();
    };
    round();
    // One of the handlers gets a trap of its own, then the class another one, and then the prototype between them.
    first.get = () => "own";
    round();
    Base.prototype.get = function (target, key) {
        return "replaced " + this.tag + target[key];
    };
    round();
    Mutable.prototype.get = () => "between";
    round();
    delete Mutable.prototype.get;
    delete Base.prototype.get;
    round();
}

// What the target allows the trap to report.
for (const make of [makeCatching, makeInlined]) {
    const read = make();
    const counts = new Map();
    const handler = { get: (target, key) => target.report };
    const frozen = Object.freeze({ value: 1, report: 1 });
    const lying = Object.freeze({ value: 1, report: 2 });
    const open = { value: 1, report: 3 };
    const noGetter = Object.defineProperty({ report: 4 }, "value", { set() {} });
    const noGetterHonest = Object.defineProperty({}, "value", { set() {} });
    const proxies = [frozen, open, lying, noGetter, noGetterHonest].map(target => new Proxy(target, handler));
    for (let i = 0; i < 2000; ++i) tally(counts, read(proxies[0]));
    for (let i = 0; i < 5000; ++i) tally(counts, read(proxies[i % 5]));
    log.push(outcomes(counts));
}

// A trap that freezes the property while it runs, late, and one that leaves its compiled code before it returns.
for (const make of [makeCatching, makeInlined]) {
    const read = make();
    const counts = new Map();
    let freeze = false;
    const target = { value: 1, report: 2 };
    const handler = {
        get(target, key) {
            if (freeze) Object.freeze(target);
            return target.report + 0;
        },
    };
    const proxy = new Proxy(target, handler);
    for (let i = 0; i < 3000; ++i) tally(counts, read(proxy));
    target.report = "text";
    tally(counts, read(proxy));
    freeze = true;
    for (let i = 0; i < 100; ++i) tally(counts, read(proxy));
    log.push(outcomes(counts));
}

// A trap that invalidates the code of its caller while it runs: the caller relies on the method the prototype holds.
{
    const proto = { method: () => 1 };
    const object = Object.create(proto);
    let act = false;
    const target = { value: 1, report: 2 };
    const proxy = new Proxy(target, {
        get(target) {
            if (act) {
                proto.method = () => 100;
                Object.freeze(target);
            }
            return target.report;
        },
    });
    const read = new Function(
        "o",
        "object",
        "let r = object.method(); try { r += o.value; } catch (e) { r += e.name; } return r + object.method();"
    );
    let sum = 0;
    for (let i = 0; i < 3000; ++i) sum += read(proxy, object);
    act = true;
    log.push("invalidated " + sum + " " + read(proxy, object) + " " + read(proxy, object));
}

// Another proxy as the target, whose traps run during the check.
{
    const read = makeCatching();
    const counts = new Map();
    let described = 0;
    let fail = false;
    const inner = new Proxy(
        { value: 1 },
        {
            getOwnPropertyDescriptor(target, key) {
                ++described;
                if (fail) throw new Error("descriptor trap");
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
        }
    );
    const proxy = new Proxy(inner, { get: () => 5 });
    for (let i = 0; i < 2000; ++i) tally(counts, read(proxy));
    fail = true;
    for (let i = 0; i < 10; ++i) tally(counts, read(proxy));
    log.push(outcomes(counts) + ", described " + described);
}

// Traps that throw, and their stack traces.
{
    const catching = makeCatching();
    const inlined = makeInlined();
    const counts = new Map();
    let i = 0;
    const thrower = new Proxy(
        {},
        {
            get(target, key) {
                if (i % 3 === 0) throw new RangeError("trap " + key);
                return i % 3;
            },
        }
    );
    for (i = 0; i < 3000; ++i) {
        tally(counts, catching(thrower));
        tally(counts, inlined(thrower));
    }
    log.push(outcomes(counts));

    const names = error =>
        error.stack
            .split("\n")
            .slice(1, 4)
            .map(line => line.trim().split(" ")[1])
            .join(">");
    const tracer = new Proxy(
        {},
        {
            get: function theTrap() {
                return names(new Error());
            },
        }
    );
    const reader = function reader(o) {
        return o.value;
    };
    const outer = function outer(o) {
        return reader(o);
    };
    let trace = "";
    for (let j = 0; j < 3000; ++j) trace = reader(tracer) + " " + outer(tracer);
    log.push(trace);
}

// A trap that reads its receiver without end.
{
    const handler = { get: (target, key, receiver) => receiver.value };
    const endless = new Proxy({}, handler);
    const catching = makeCatching();
    const outcomesOfEndless = new Set();
    for (let i = 0; i < 20; ++i) outcomesOfEndless.add(catching(endless));
    log.push([...outcomesOfEndless].join(", "));
}

// Traps that make garbage while only the call holds the target.
{
    const read = makeRead();
    const handler = {
        get(target, key) {
            const report = target.value;
            target = null;
            const garbage = [];
            for (let i = 0; i < 100; ++i) garbage.push({ i });
            return report + garbage.length;
        },
    };
    let sum = 0;
    for (let i = 0; i < 3000; ++i) sum += read(new Proxy({ value: i }, handler));
    log.push("garbage " + sum);
}

for (const line of log) print(line);
