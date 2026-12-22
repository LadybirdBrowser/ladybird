// Compiled code calls Object.defineProperty and Reflect.defineProperty through runtime helpers that define the property
// where that runs no code, and calls the builtins for the rest. What the calls give, and the order of the steps that
// code can see, must be the interpreter's, also where a site that defined plain properties gets other kinds later.

const log = [];
const describe = (object, key) => {
    const descriptor = Object.getOwnPropertyDescriptor(object, key);
    if (descriptor === undefined) return "missing";
    return Object.entries(descriptor)
        .map(([field, value]) => field + "=" + (typeof value === "function" ? value.name : String(value)))
        .join(",");
};

function define(target, key, attributes) {
    Object.defineProperty(target, key, attributes);
    return describe(target, key);
}
function reflect(target, key, attributes) {
    return Reflect.defineProperty(target, key, attributes) + " " + describe(target, key);
}
function call(f, ...args) {
    try {
        return f(...args);
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function getter() {
    return 1;
}
let sum = 0;
for (let i = 0; i < 3000; ++i) {
    sum += define({}, "x", { value: i, writable: true, enumerable: true, configurable: true }).length;
    sum += define({ a: i }, "y", { get: getter, configurable: true }).length;
    sum += reflect({}, "z", { value: i & 7 }).length;
}
console.log("warm", sum);

const symbol = Symbol("s");
const loggingAttributes = {};
for (const field of ["set", "get", "writable", "value", "configurable", "enumerable"]) {
    Object.defineProperty(loggingAttributes, field, {
        get() {
            log.push(field);
            return field === "value" ? 1 : field === "get" || field === "set" ? undefined : true;
        },
    });
}
const proxyTarget = new Proxy(
    {},
    {
        defineProperty(target, key, descriptor) {
            log.push("trap " + String(key));
            return Reflect.defineProperty(target, key, descriptor);
        },
    }
);
const proxyAttributes = new Proxy(
    { value: 2 },
    {
        has(target, key) {
            log.push("has " + key);
            return key in target;
        },
    }
);
function named() {}
const cases = [
    ["symbol", f => f({}, symbol, { value: 1 })],
    ["index key", f => f({}, "0", { value: 1, enumerable: true })],
    ["number key", f => f({}, 7, { value: 1 })],
    ["object key", f => f({}, { toString: () => "k" }, { value: 1 })],
    ["frozen", f => f(Object.freeze({ a: 1 }), "a", { value: 2 })],
    ["frozen same", f => f(Object.freeze({ a: 1 }), "a", { value: 1 })],
    ["non-extensible", f => f(Object.preventExtensions({}), "b", { value: 1 })],
    ["sealed", f => f(Object.seal({ a: 1 }), "a", { enumerable: false })],
    ["bad getter", f => f({}, "x", { get: 1 })],
    ["getter and value", f => f({}, "x", { get: getter, value: 1 })],
    ["empty attributes", f => f({}, "x", {})],
    ["inherited fields", f => f({}, "x", Object.create({ value: 3, enumerable: true }))],
    ["field getters", f => f({}, "x", loggingAttributes)],
    ["proxy attributes", f => f({}, "x", proxyAttributes)],
    ["proxy target", f => f(proxyTarget, "p", { value: 1 })],
    ["array length", f => f([1, 2, 3], "length", { value: 1 })],
    ["bad array length", f => f([1], "length", { value: -1 })],
    ["array index", f => f([1], "3", { value: 4, writable: true, enumerable: true, configurable: true })],
    ["function name", f => f(named, "name", { value: "renamed" })],
    ["typed array", f => f(new Uint8Array(2), "1", { value: 300 })],
    ["primitive target", f => f(1, "x", {})],
    ["primitive attributes", f => f({}, "x", 1)],
];
for (const [name, run] of cases) {
    log.length = 0;
    console.log(name, "|", call(run, define), "|", call(run, reflect), "|", log.join(";"));
}

let again = 0;
for (let i = 0; i < 1000; ++i) {
    again += define({}, "x", { value: i, enumerable: true }).length;
    again += reflect({}, "y", { get: getter }).length;
}
console.log("again", again);

// A field inherited from Object.prototype counts like an own one.
Object.prototype.enumerable = true;
console.log("inherited from Object.prototype", call(define, {}, "x", { value: 1 }), call(reflect, {}, "y", {}));
delete Object.prototype.enumerable;
console.log("after delete", call(define, {}, "x", { value: 1 }));
