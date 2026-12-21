// Compiled code that calls through Reflect.apply, Function.prototype.apply and Reflect.construct, warmed up with one
// type and then given others, which makes it exit inside the functions it called or constructed. The frames it
// continues in after an exit must be those of the calls and constructs, with their `this` values and arguments.

const log = [];

function P(x) {
    this.x = x;
    this.y = x * 2;
}
function constructP(v) {
    return Reflect.construct(P, [v]);
}

class B {
    constructor(x) {
        this.x = x;
        this.y = x * 2;
    }
    scaled(k) {
        return this.x * k + this.y;
    }
}
class D extends B {
    constructor(x) {
        super(x);
        this.z = x * 3;
    }
    scaled(k) {
        return super.scaled(k) + this.z;
    }
}
function constructD(v) {
    return Reflect.construct(D, [v]);
}

function add(a, b) {
    return a + b;
}
function applyAdd(a, b) {
    return Reflect.apply(add, undefined, [a, b]);
}
function applyAddThroughApply(a, b) {
    return add.apply(undefined, [a, b]);
}
function applyMethod(object, k) {
    return Reflect.apply(object.scaled, object, [k]);
}
function applyMethodThroughApply(object, k) {
    return object.scaled.apply(object, [k]);
}

function describe(value) {
    if (typeof value !== "object" || value === null) return typeof value + ":" + String(value);
    return Object.getPrototypeOf(value).constructor.name + ":" + JSON.stringify(value);
}
function run(name, f) {
    try {
        log.push(name + " " + describe(f()));
    } catch (e) {
        log.push(name + " threw " + e.name);
    }
}

for (let i = 0; i < 200; ++i) {
    constructP(i);
    constructD(i);
    applyAdd(i, 1);
    applyAddThroughApply(i, 1);
    applyMethod(new B(i), 2);
    applyMethod(new D(i), 2);
    applyMethodThroughApply(new B(i), 2);
    applyMethodThroughApply(new D(i), 2);
}

for (const v of [1.5, "s", {}, 7, null]) {
    run("constructP", () => constructP(v));
    run("constructD", () => constructD(v));
    run("applyAdd", () => applyAdd(v, 1));
    run("applyAddThroughApply", () => applyAddThroughApply(1, v));
    run("applyMethod B", () => applyMethod(new B(v), v));
    run("applyMethod D", () => applyMethod(new D(v), v));
    run("applyMethodThroughApply B", () => applyMethodThroughApply(new B(v), 2));
    run("applyMethodThroughApply D", () => applyMethodThroughApply(new D(v), v));
}

for (const line of log) console.log(line);
