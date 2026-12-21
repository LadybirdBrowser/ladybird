// Compiled code probes Object.hasOwn and Reflect.has, and looks up Reflect.get, the getter of
// Object.prototype.__proto__ and Error.isError through runtime helpers, leaving what those cannot tell to the
// builtins. What they return or throw must be the interpreter's for values of every kind, also when objects change
// inside the compiled loops and when the builtins are replaced.

const log = [];
const symbol = Symbol("s");
class A {
    m() {}
}
A.prototype.inherited = "A";
class MyError extends TypeError {}

function keyObject(name) {
    return {
        toString() {
            log.push("key " + name);
            return name;
        },
    };
}

function show(value) {
    if (value === undefined) return "undefined";
    if (value === null) return "null";
    if (typeof value === "symbol") return value.toString();
    if (typeof value === "function") return "function";
    if (value === A.prototype) return "A.prototype";
    if (value === Object.prototype) return "Object.prototype";
    if (value === Array.prototype) return "Array.prototype";
    if (value === String.prototype) return "String.prototype";
    if (value === Number.prototype) return "Number.prototype";
    if (typeof value === "object") return "object";
    return String(value);
}

function attempt(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const hasOwn = (object, key) => Object.hasOwn(object, key);
const reflectHas = (object, key) => Reflect.has(object, key);
const reflectGet = (object, key) => Reflect.get(object, key);
const reflectGetWithReceiver = (object, key, receiver) => Reflect.get(object, key, receiver);
const proto = object => object.__proto__;
const isError = value => Error.isError(value);

const getterReceiver = {
    get value() {
        return this === getterReceiver ? "self" : "other";
    },
};
const plain = { a: 1, [symbol]: 2, 0: "zero" };
const array = [10, 20];
const nullPrototype = Object.assign(Object.create(null), { a: 3 });
const proxied = new Proxy(
    { a: 4 },
    {
        has(target, key) {
            log.push("has trap " + String(key));
            return key in target;
        },
        get(target, key, receiver) {
            log.push("get trap " + String(key));
            return target[key];
        },
        getOwnPropertyDescriptor(target, key) {
            log.push("descriptor trap " + String(key));
            return Object.getOwnPropertyDescriptor(target, key);
        },
        getPrototypeOf(target) {
            log.push("prototype trap");
            return A.prototype;
        },
    }
);
const errorProxy = new Proxy(new Error("e"), {});

const objectsToTry = () => [
    new A(),
    plain,
    array,
    nullPrototype,
    proxied,
    getterReceiver,
    function f() {},
    new MyError("x"),
    errorProxy,
];
const otherValues = () => ["string", 1, 1.5, true, symbol, 10n, null, undefined];
const keys = () => ["a", "m", "inherited", "length", "value", "missing", symbol, 0, 1, "0", -1, 1.5, keyObject("a")];

const warmObjects = [new A(), plain, { a: 5, b: 6 }];
const warmKeys = ["a", "m", "b", "inherited"];
for (const [name, f] of [
    ["hasOwn", hasOwn],
    ["Reflect.has", reflectHas],
    ["Reflect.get", reflectGet],
]) {
    let warm = 0;
    for (let i = 0; i < 3000; ++i) warm += attempt(f, warmObjects[i % 3], warmKeys[i & 3]).length;
    const results = [];
    for (const object of objectsToTry().concat(otherValues()))
        for (const key of keys()) results.push(attempt(f, object, key));
    console.log(name, warm, results.join(" "));
    console.log(name, "log", log.splice(0).join(", "));
    console.log(name, "few arguments", attempt(f), attempt(f, plain), attempt(f, null, keyObject("x")));
    console.log(name, "log", log.splice(0).join(", "));
}

let warm = 0;
for (let i = 0; i < 3000; ++i) warm += attempt(reflectGetWithReceiver, warmObjects[i % 3], "a", plain).length;
console.log(
    "Reflect.get with receiver",
    warm,
    attempt(reflectGetWithReceiver, getterReceiver, "value", getterReceiver),
    attempt(reflectGetWithReceiver, getterReceiver, "value", plain),
    attempt(reflectGetWithReceiver, getterReceiver, "value"),
    attempt(reflectGetWithReceiver, plain, "a", 5),
    attempt(reflectGetWithReceiver, proxied, "a", plain)
);
console.log("log", log.splice(0).join(", "));

warm = 0;
for (let i = 0; i < 3000; ++i) warm += attempt(proto, warmObjects[i % 3]).length;
console.log(
    "__proto__",
    warm,
    objectsToTry()
        .concat(otherValues())
        .map(value => attempt(proto, value))
        .join(" ")
);
console.log("log", log.splice(0).join(", "));

warm = 0;
const warmValues = [new Error("a"), {}, new TypeError("b"), 1];
for (let i = 0; i < 3000; ++i) warm += attempt(isError, warmValues[i & 3]).length;
console.log(
    "Error.isError",
    warm,
    objectsToTry()
        .concat(otherValues())
        .map(value => attempt(isError, value))
        .join(" "),
    attempt(() => Error.isError()),
    attempt(isError, Object.create(Error.prototype)),
    attempt(isError, { [Symbol.toStringTag]: "Error" })
);

// Objects that change between the lookups of a compiled loop.
function changeInLoop(n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        const object = new A();
        object.a = i;
        const before = [Object.hasOwn(object, "a"), Reflect.has(object, "m"), Reflect.get(object, "a")];
        if (i & 1) delete object.a;
        else Object.defineProperty(object, "a", { get: () => "getter", configurable: true });
        if (i % 3 === 0) delete A.prototype.m;
        else A.prototype.m = function () {};
        if (i % 4 === 0) Object.setPrototypeOf(object, Array.prototype);
        const after = [
            Object.hasOwn(object, "a"),
            Reflect.has(object, "m"),
            Reflect.get(object, "a"),
            object.__proto__ === A.prototype,
        ];
        results.push(before.join(",") + ">" + after.join(","));
    }
    return results;
}
let changes = 0;
for (let i = 0; i < 30; ++i) changes += changeInLoop(60).length;
console.log("changes in the loop", changes, changeInLoop(8).join(" "));

// Builtins replaced after the code was compiled.
function callAll(object) {
    return [
        Object.hasOwn(object, "a"),
        Reflect.has(object, "a"),
        Reflect.get(object, "a"),
        object.__proto__ === Object.prototype,
        Error.isError(object),
    ].join(",");
}
for (let i = 0; i < 3000; ++i) callAll(warmObjects[i % 3]);
console.log("before replacing", callAll(plain));
const originals = [Object.hasOwn, Reflect.has, Reflect.get, Error.isError];
const protoAccessor = Object.getOwnPropertyDescriptor(Object.prototype, "__proto__");
Object.hasOwn = () => "replaced hasOwn";
Reflect.has = () => "replaced has";
Reflect.get = () => "replaced get";
Error.isError = () => "replaced isError";
Object.defineProperty(Object.prototype, "__proto__", { get: () => "replaced getter", configurable: true });
console.log("after replacing", callAll(plain));
// The restored builtins run again.
[Object.hasOwn, Reflect.has, Reflect.get, Error.isError] = originals;
Object.defineProperty(Object.prototype, "__proto__", protoAccessor);
console.log("restored", callAll(plain));
