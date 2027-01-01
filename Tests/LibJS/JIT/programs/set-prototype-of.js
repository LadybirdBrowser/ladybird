const setter = Object.getOwnPropertyDescriptor(Object.prototype, "__proto__").set;
function builtin(o, p) {
    return Object.setPrototypeOf(o, p);
}
function property(o, p) {
    o.__proto__ = p;
}
function extracted(o, p) {
    return setter.call(o, p);
}

const proto = { x: 42 };
const frozen = Object.freeze({});
for (const set of [builtin, property, extracted]) {
    for (let i = 0; i < 100; ++i) {
        const o = {};
        const result = set(o, proto);
        if (result !== (set === builtin ? o : undefined) || o.x !== 42) throw new Error("set failed");
    }
    const o = {};
    console.log(set(o, null) === o, Object.getPrototypeOf(o) === null);
    console.log(set(frozen, Object.prototype) === frozen);
    const target = {};
    const proxy = new Proxy(target, {
        setPrototypeOf(t, value) {
            console.log("trap", value === proto);
            return Reflect.setPrototypeOf(t, value);
        },
    });
    console.log(set(proxy, proto) === proxy, target.x);
    const cycle = {};
    const child = Object.create(cycle);
    for (const [a, b] of [
        [frozen, proto],
        [Object.prototype, proto],
        [cycle, cycle],
        [cycle, child],
        [{}, 0],
        [1, proto],
        [null, 0],
        [undefined, proto],
    ]) {
        try {
            console.log(set(a, b) === a);
        } catch (e) {
            console.log(e.name);
        }
    }
    console.log(Object.getPrototypeOf(cycle) === Object.prototype);
}
