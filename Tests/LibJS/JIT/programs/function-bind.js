// Compiled code makes the bound functions of Function.prototype.bind with any number of arguments to bind through a
// runtime helper, which binds like the builtin does where that runs no other code, and leaves the rest to it. The
// bound functions must be the interpreter's, with the same length, name, prototype and behavior, for targets of every
// kind, before and after their "length" and "name" are read or changed, and getters must run when binding.

const log = [];
const describe = f => {
    if (typeof f !== "function") return String(f);
    const prototype = Object.getPrototypeOf(f);
    const length = Object.getOwnPropertyDescriptor(f, "length");
    const name = Object.getOwnPropertyDescriptor(f, "name");
    return [
        typeof f.name === "string" ? f.name : "no name",
        Object.is(f.length, -0) ? "-0" : f.length,
        prototype === Function.prototype ? "Function.prototype" : prototype === null ? "null" : "other",
        Object.getOwnPropertyNames(f).join("/"),
        [length?.writable, length?.enumerable, length?.configurable, name?.writable].join(","),
    ].join(" ");
};

function call(f, ...args) {
    try {
        return f(...args);
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function target(a, b, c) {
    return [this?.x, a, b, c].join("|");
}
const self = { x: "self" };
const bindNone = f => f.bind();
const bindThis = (f, value) => f.bind(value);
const bindOne = (f, value, a) => f.bind(value, a);
const bindTwo = (f, value, a, b) => f.bind(value, a, b);
const bindThree = (f, value, a, b, c) => f.bind(value, a, b, c);
const bindFour = (f, value, a, b, c, d) => f.bind(value, a, b, c, d);
const bindSeven = (f, value, a) => f.bind(value, a, 2, 3, 4, 5, 6, 7);
const binders = [
    ["none", f => bindNone(f)],
    ["this", f => bindThis(f, self)],
    ["one", f => bindOne(f, self, 1)],
    ["two", f => bindTwo(f, self, 1, 2)],
    ["three", f => bindThree(f, self, 1, 2, 3)],
    ["four", f => bindFour(f, self, 1, 2, 3, 4)],
    ["seven", f => bindSeven(f, self, 1)],
];

let warm = 0;
for (let i = 0; i < 1000; ++i) {
    warm += bindNone(target)(i).length;
    warm += bindThis(target, self)(i).length;
    warm += bindOne(target, self, i)(1, 2).length;
    warm += bindTwo(target, self, i, 1)(2).length;
    warm += bindThree(target, self, i, 1, 2)().length;
    warm += bindFour(target, self, i, 1, 2, 3)().length;
    warm += bindSeven(target, self, i)().length;
    // Fresh closures, whose length and name nothing read before.
    warm += bindOne(function (a, b) {}, null, i).length;
    warm += bindThis((a, b, c) => a, null).name.length;
}
console.log("warm", warm);

const targets = () => {
    const withLength = function (a) {};
    Object.defineProperty(withLength, "length", { value: 5.7 });
    const lengths = [Infinity, -Infinity, NaN, -1, -0, 2 ** 53, 2 ** 31 + 0.5, "3", undefined].map(value => {
        const f = function () {};
        Object.defineProperty(f, "length", { value });
        return [`length ${String(value)}`, f];
    });
    const noLength = function (a, b) {};
    delete noLength.length;
    const noName = function named(a, b) {};
    delete noName.name;
    const getters = function (a) {};
    Object.defineProperty(getters, "length", {
        get() {
            log.push("length getter");
            return 4;
        },
    });
    Object.defineProperty(getters, "name", {
        get() {
            log.push("name getter");
            return "from getter";
        },
    });
    const numberName = function () {};
    Object.defineProperty(numberName, "name", { value: 42 });
    const read = function read(a, b) {};
    read.length + read.name;
    const renamed = function (a) {};
    Object.defineProperty(renamed, "name", { value: "renamed" });
    const nullPrototype = function (a) {};
    Object.setPrototypeOf(nullPrototype, null);
    const otherPrototype = function (a, b) {};
    Object.setPrototypeOf(otherPrototype, function () {});
    const inheritedLength = function () {};
    delete inheritedLength.length;
    Object.setPrototypeOf(
        inheritedLength,
        Object.defineProperty(Object.create(Function.prototype), "length", { value: 9 })
    );
    class Static {
        static name() {}
    }
    class StaticField {
        static name = "field";
    }
    return [
        ["target", target],
        ["fresh", function fresh(a, b) {}],
        ["anonymous", function () {}],
        ["arrow", (a, b, c, d) => a],
        ["async", async function asyncFunction(a) {}],
        ["generator", function* generator(a, b) {}],
        ["async generator", async function* asyncGenerator() {}],
        ["class", class K {}],
        [
            "class with constructor",
            class C {
                constructor(a, b) {}
            },
        ],
        ["static name method", Static],
        ["static name field", StaticField],
        ["getter", Object.getOwnPropertyDescriptor({ get g() {} }, "g").get],
        ["native", Math.max],
        ["bound", target.bind(null, 1)],
        ["frozen", Object.freeze(function frozen(a, b, c) {})],
        ["long name", function aNameThatIsLongerThanThirtyTwoCharacters() {}],
        ["non-ASCII name", function ñame() {}],
        ["with length", withLength],
        ...lengths,
        ["no length", noLength],
        ["no name", noName],
        ["getters", getters],
        ["number name", numberName],
        ["read", read],
        ["renamed", renamed],
        ["null prototype", nullPrototype],
        ["other prototype", otherPrototype],
        ["inherited length", inheritedLength],
        ["proxy", new Proxy(target, {})],
        [
            "proxy with traps",
            new Proxy(target, {
                getPrototypeOf(t) {
                    log.push("getPrototypeOf trap");
                    return Reflect.getPrototypeOf(t);
                },
                get(t, key) {
                    log.push("get trap " + String(key));
                    return Reflect.get(t, key);
                },
            }),
        ],
        ["not callable", {}],
        ["undefined", undefined],
    ];
};
for (const [name, f] of targets()) {
    for (const [kind, bind] of binders) {
        log.length = 0;
        console.log(
            name,
            kind,
            call(() => describe(bind(f))),
            log.join(",")
        );
    }
}

// The name and length of bound functions read later, or never.
const later = [];
for (let i = 0; i < 50; ++i)
    later.push(
        bindOne(
            i & 1
                ? target
                : function late(a, b) {
                      return "late";
                  },
            self,
            i
        )
    );
console.log("later", later.map(f => f.name + f.length).join(","));
console.log("never", later.map(f => f(1, 2).length).join(","));

console.log(
    "calls",
    bindThis(target, self)(1, 2, 3),
    bindOne(target, self, 1)(2, 3),
    bindTwo(target, null, 1, 2)(3),
    bindThree(target, self, 1, 2, 3)(4),
    bindOne(bindOne(target, self, 1), null, 2)(3)
);
class P {
    constructor(a, b) {
        this.v = a + b;
    }
}
console.log("construct", new (bindOne(P, self, 1))(2).v, new (bindTwo(P, self, 1, 2))().v);
console.log("instanceof", new (bindThis(P, self))(1, 2) instanceof bindThis(P, self));
console.log("bound bound", bindNone(bindOne(target, self, 1)).name, bindNone(bindNone(target)).length);

// The bound arguments survive collections of garbage.
const kept = [];
for (let i = 0; i < 200; ++i) {
    kept.push(bindThree(target, { x: "x" + i }, { toString: () => "a" + i }, "b" + i, [i]));
    if (i % 50 === 0) gc();
}
gc();
console.log(
    "kept",
    kept
        .map(f => f())
        .slice(-3)
        .join(","),
    kept.length
);

// Many bound arguments, which compiled code passes on the stack, survive collections of garbage too.
function sum(...values) {
    return values.map(String).join("+");
}
const bindMany = (f, a, b) => f.bind(null, a, { toString: () => "o" + a }, b, [a, b], "s" + b, a * 0.5, b, a);
const keptMany = [];
for (let i = 0; i < 1000; ++i) {
    keptMany.push(bindMany(sum, i, "b" + i));
    if (i % 250 === 0) gc();
}
gc();
console.log("kept many", keptMany[0](), keptMany[999](9), keptMany[999].length, keptMany[999].name);

// Explicit undefined values are bound like any other value, and count as bound arguments.
function args(...values) {
    return [String(this), values.length, ...values.map(String)].join("|");
}
const bindUndefinedArgument = f => f.bind(self, undefined);
const bindUndefinedThis = f => f.bind(undefined);
const bindTwoUndefined = f => f.bind(null, undefined, undefined);
const bindHole = f => f.bind(null, 1, undefined, 3);
const withUndefined = [];
for (let i = 0; i < 1000; ++i) {
    const results = [bindUndefinedArgument, bindUndefinedThis, bindNone, bindTwoUndefined, bindHole].map(bind => {
        const bound = bind(target);
        const boundArgs = bind(args);
        return [bound.length, bound.name, bound(7), boundArgs(8)].join(" ");
    });
    if (i === 0 || i === 999) withUndefined.push(results.join(" / "));
}
console.log("undefined", withUndefined.join("\n"));

// Getters and traps run in the builtin's order in compiled code too.
const ordered = () => {
    const inherited = function (a, b) {};
    delete inherited.name;
    Object.setPrototypeOf(
        inherited,
        Object.create(Function.prototype, {
            name: {
                get() {
                    log.push("inherited name getter");
                    return "inherited";
                },
            },
        })
    );
    const deleting = function deleting(a) {};
    Object.defineProperty(deleting, "length", {
        get() {
            log.push("length getter deletes name");
            delete deleting.name;
            return 2;
        },
    });
    const behindProxy = function behindProxy(a, b, c) {};
    Object.setPrototypeOf(
        behindProxy,
        new Proxy(Function.prototype, {
            getPrototypeOf(t) {
                log.push("prototype getPrototypeOf trap");
                return Reflect.getPrototypeOf(t);
            },
            get(t, key, receiver) {
                log.push("prototype get trap " + String(key));
                return Reflect.get(t, key, receiver);
            },
            getOwnPropertyDescriptor(t, key) {
                log.push("prototype getOwnPropertyDescriptor trap " + String(key));
                return Reflect.getOwnPropertyDescriptor(t, key);
            },
        })
    );
    return [inherited, deleting, behindProxy];
};
for (let i = 0; i < 300; ++i) {
    const results = ordered().map(f => {
        log.length = 0;
        const bound = bindOne(f, self, 1);
        return [bound.name, bound.length, log.join(",")].join(" ");
    });
    if (i === 0 || i === 299) console.log("ordered", results.join(" / "));
}

// A bind that makes the first bound function of a target with a new prototype changes the shape of that prototype,
// which compiled code that read it before must notice.
function bindAndRead(fn, prototype) {
    const before = prototype.x + fn.y;
    const bound = fn.bind(null);
    prototype.x = 10;
    return [before, prototype.x + fn.y, Object.getPrototypeOf(bound) === prototype].join(" ");
}
const rebound = [];
for (let i = 0; i < 300; ++i) {
    const prototype = Object.setPrototypeOf({ x: i }, Function.prototype);
    const fn = Object.setPrototypeOf(function () {}, prototype);
    fn.y = 1;
    rebound.push(bindAndRead(fn, prototype));
}
console.log("rebound", rebound.slice(-3).join(","), new Set(rebound.map(r => r.split(" ")[2])).size);
