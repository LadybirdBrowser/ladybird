// Compiled code calls Function.prototype.toString of functions through a runtime helper, and leaves other values to
// the builtin, which throws for them. What it returns or throws must be the interpreter's for values of every kind,
// also when the builtin is replaced.

const toString = Function.prototype.toString;
class A {
    method() {}
    get getter() {
        return 1;
    }
    static staticMethod() {}
}
function plain(a, b) {
    return a + b;
}
const descriptor = Object.getOwnPropertyDescriptor(A.prototype, "getter");
const values = [
    plain,
    x => x * 2,
    async function asyncFunction() {},
    function* generator() {},
    async function* asyncGenerator() {},
    A,
    A.prototype.method,
    A.staticMethod,
    descriptor.get,
    Math.max,
    Array.prototype.push,
    toString,
    plain.bind(null, 1),
    new Proxy(plain, {}),
    Proxy.revocable(plain, {}).proxy,
    {},
    [],
    "function",
    1,
    null,
    undefined,
    Symbol("s"),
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

function loop(functions, n) {
    const results = [];
    for (let i = 0; i < n; ++i) results.push(functions[i % functions.length].toString());
    return results.join("|");
}

for (let round = 0; round < 3; ++round) {
    for (const value of values) console.log(viaCall(value), viaMethod(value));
    console.log(loop([plain, Math.max, x => x], 6));
}

const functions = [plain, Math.min];
for (let round = 0; round < 50; ++round) loop(functions, 4);
Function.prototype.toString = () => "replaced";
console.log(loop(functions, 2));
Function.prototype.toString = toString;
console.log(loop(functions, 2));
