function defineAt(o, k, v) {
    const before = o.length;
    const value = o[k];
    const ok = Reflect.defineProperty(o, k, { value: v });
    return [before, value, ok, o[k], o.length];
}
for (let i = 0; i < 100; ++i) {
    const a = [i, 1, 2];
    const out = defineAt(a, 1, i);
    if (out[3] !== i || out[4] !== 3) throw new Error("old element");
}
for (const a of [
    [1],
    [1, , 3],
    Object.seal([1, 2]),
    Object.freeze([1, 2]),
    Object.preventExtensions([]),
    Object.defineProperty([1, 2], "length", { writable: false }),
    Object.create(null),
    new Uint8Array(2),
]) {
    console.log(JSON.stringify(defineAt(a, 0, 42)), JSON.stringify(defineAt(a, "4", 21)));
}
function extend(a, x) {
    const n = a.length;
    Object.defineProperty(a, n, { value: x, writable: true, configurable: true, enumerable: true });
    return a.length + a[n];
}
for (let i = 0; i < 100; ++i) if (extend([1, 2], i) !== 3 + i) throw Error("old length");
console.log(extend([], 42));
try {
    extend(Object.defineProperty([], "length", { writable: false }), 5);
} catch (e) {
    console.log(e.name);
}
let called = 0;
const t = new Proxy([], {
    defineProperty(t, k, d) {
        ++called;
        return Reflect.defineProperty(t, k, d);
    },
});
console.log(extend(t, 42), called);

function install(a, i) {
    a.__defineGetter__(i, () => 55);
    a.__defineSetter__(i, x => {
        a.saved = x;
    });
    a[i] = 77;
    return [a.length, a[i], a.saved];
}
for (let i = 0; i < 100; ++i) install([], 0);
console.log(JSON.stringify(install([1], 2)));
const fixed = Object.defineProperty([1], "length", { writable: false });
console.log(JSON.stringify(install(fixed, 0)));
try {
    install(fixed, 1);
} catch (e) {
    console.log(e.name, fixed.length, 1 in fixed);
}
