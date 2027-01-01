function define(o, key, get, set) {
    o.__defineGetter__(key, get);
    o.__defineSetter__(key, set);
    return o;
}
function getter() {
    return this.y;
}
function setter(v) {
    this.y = v;
}
const symbol = Symbol();
for (let i = 0; i < 100; ++i) {
    const key = ["x", 1, symbol][i % 3];
    const o = define({}, key, getter, setter);
    o[key] = i;
    if (o[key] !== i) throw new Error("missing accessor");
}
for (const o of [
    {},
    { x: 1 },
    {
        get x() {
            return 0;
        },
    },
    Object.preventExtensions({ x: 1 }),
    [],
]) {
    const d = Object.getOwnPropertyDescriptor(define(o, "x", getter, setter), "x");
    console.log(d.get === getter, d.set === setter, d.enumerable, d.configurable);
}
for (const target of [Object.freeze({}), Object.seal({ x: 1 }), Object.freeze([1])]) {
    try {
        define(target, "x", getter, setter);
    } catch (e) {
        console.log(e.name);
    }
}
const object = new Proxy(
    {},
    {
        defineProperty(t, k, d) {
            console.log("trap", k, "get" in d, "set" in d, d.enumerable, d.configurable);
            return Reflect.defineProperty(t, k, d);
        },
    }
);
define(
    object,
    {
        toString() {
            console.log("key");
            return "x";
        },
    },
    getter,
    setter
);
console.log(object.__lookupGetter__("x") === getter, object.__lookupSetter__("x") === setter);
try {
    define(
        {},
        {
            toString() {
                throw Error("unexpected conversion");
            },
        },
        0,
        setter
    );
} catch (e) {
    console.log(e.name);
}
const array = [];
define(array, 4, getter, setter);
console.log(array.length, array.__lookupGetter__(4) === getter);
