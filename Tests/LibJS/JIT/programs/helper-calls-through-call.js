// Builtins with runtime helpers called through Function.prototype.call: what they return or throw must be the
// interpreter's for every `this` value and argument, also when they change after the code was compiled.

const log = [];
const create = Object.create;
const bind = Function.prototype.bind;
const getPrototypeOf = Object.getPrototypeOf;

function createThroughCall(proto) {
    return create.call(null, proto);
}
function bindThroughCall(f, t) {
    return bind.call(f, t);
}
function prototypeThroughCall(value) {
    return getPrototypeOf.call(undefined, value);
}
function target() {
    return this === undefined ? "undefined" : typeof this;
}

function describe(value) {
    if (typeof value === "function") return "function:" + value.name + ":" + value();
    if (typeof value !== "object" || value === null) return typeof value + ":" + String(value);
    const proto = Object.getPrototypeOf(value);
    return "object:" + (proto === null ? "null" : proto === Object.prototype ? "Object.prototype" : typeof proto);
}
function run(name, f) {
    try {
        log.push(name + " " + describe(f()));
    } catch (e) {
        log.push(name + " threw " + e.name);
    }
}

const proto = { p: 1 };
for (let i = 0; i < 100; ++i) {
    createThroughCall(proto);
    bindThroughCall(target, proto);
    prototypeThroughCall(proto);
}
for (const value of [proto, null, undefined, 1, "s", target, Object.prototype]) {
    run("create", () => createThroughCall(value));
    run("bind", () => bindThroughCall(target, value));
    run("bind of value", () => bindThroughCall(value, proto));
    run("prototype", () => prototypeThroughCall(value));
}

for (const line of log) console.log(line);
