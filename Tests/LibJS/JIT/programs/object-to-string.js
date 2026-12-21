// Compiled code gives Object.prototype.toString of objects from the cache of their shapes, called as a method and
// through Function.prototype.call, and leaves the rest to the builtin. What it returns or throws must be the
// interpreter's for values of every kind, also when tags change inside the compiled loops and when the builtin is
// replaced.

const toString = Object.prototype.toString;
class A {}
class Tagged {
    get [Symbol.toStringTag]() {
        return "Getter";
    }
}
const proxy = new Proxy({}, {});
const revocable = Proxy.revocable([], {});
revocable.revoke();

const values = [
    {},
    { a: 1 },
    [],
    [1, 2],
    new A(),
    new Tagged(),
    { [Symbol.toStringTag]: "Own" },
    { [Symbol.toStringTag]: 1 },
    new Date(NaN),
    /x/,
    function () {},
    () => {},
    new Error("e"),
    new TypeError("e"),
    new Map(),
    new Set(),
    Promise.resolve(),
    Object.create(null),
    new Boolean(true),
    new Number(1),
    new String("s"),
    Symbol.prototype,
    Math,
    JSON,
    proxy,
    new Proxy([], {}),
    revocable.proxy,
    (function () {
        return arguments;
    })(),
    "s",
    1,
    1.5,
    true,
    Symbol("s"),
    10n,
    null,
    undefined,
];

function attempt(f) {
    try {
        return f();
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function viaCall(value) {
    return attempt(() => toString.call(value));
}

function viaMethod(value) {
    return attempt(() => value.toString());
}

function viaCallWithoutArguments() {
    return toString.call();
}

const plainObjects = [{}, { a: 1 }, new A()];
function loopViaCall(n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(toString.call(plainObjects[i % 3]));
    return results.join();
}

function loopViaMethod(object, n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(object.toString());
    return results.join();
}

for (let round = 0; round < 3; ++round) {
    for (const value of values) {
        console.log(viaCall(value), viaMethod(value));
    }
    console.log(viaCallWithoutArguments());
    console.log(loopViaCall(6));
    console.log(loopViaMethod({ b: 2 }, 3));
}

// A tag that appears on a prototype, changes and disappears while the loops run.
class B {}
const b = new B();
function tagOfB(n, change) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        if (i === change) B.prototype[Symbol.toStringTag] = "B" + i;
        if (i === change + 2) B.prototype[Symbol.toStringTag] = "Changed";
        if (i === change + 4) delete B.prototype[Symbol.toStringTag];
        results.push(toString.call(b), b.toString());
    }
    return results.join();
}
for (let round = 0; round < 50; ++round) tagOfB(8, 100);
console.log(tagOfB(8, 1));

// An accessor tag on Object.prototype, whose getter runs.
let calls = 0;
const plain = {};
function tagOfPlain(n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(toString.call(plain));
    return results.join();
}
for (let round = 0; round < 50; ++round) tagOfPlain(4);
Object.defineProperty(Object.prototype, Symbol.toStringTag, {
    get() {
        ++calls;
        return "Accessor";
    },
    configurable: true,
});
console.log(tagOfPlain(3), calls);
delete Object.prototype[Symbol.toStringTag];
console.log(tagOfPlain(2), calls);

// Replaced builtins.
const object = {};
function replaced(n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(String(object.toString()));
    return results.join();
}
for (let round = 0; round < 50; ++round) replaced(4);
Object.prototype.toString = () => "replaced";
console.log(replaced(2));
Object.prototype.toString = toString;
console.log(replaced(2));
