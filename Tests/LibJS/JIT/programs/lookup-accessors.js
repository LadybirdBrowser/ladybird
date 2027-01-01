const getter = () => {
    throw new Error("getter called");
};
const setter = () => {
    throw new Error("setter called");
};
const symbol = Symbol();
const p = {};
for (const key of ["x", 1, symbol]) {
    Object.defineProperty(p, key, { get: getter, set: setter, configurable: true });
}
const child = Object.create(p);
function lookupGetter(o, key) {
    return o.__lookupGetter__(key);
}
function read(o, key) {
    return (lookupGetter(o, key) === getter ? 1 : 0) + (o.__lookupSetter__(key) === setter ? 2 : 0);
}
for (let i = 0; i < 100; ++i) {
    for (const key of ["x", 1, symbol]) {
        if (read(child, key) !== 3) throw new Error("wrong inherited accessor");
    }
}
for (const key of [1, symbol, "x"]) {
    Object.defineProperty(child, key, { value: 42, configurable: true });
    console.log(read(child, key));
    delete child[key];
    console.log(read(child, key));
}
console.log(read(child, "missing"));
const exotic = new Proxy(
    {},
    {
        getOwnPropertyDescriptor(target, key) {
            console.log("descriptor", key);
        },
        getPrototypeOf() {
            console.log("prototype");
            return p;
        },
    }
);
console.log(read(Object.create(exotic), "x"));
console.log(
    read(child, {
        toString() {
            delete p.x;
            console.log("key");
            return "x";
        },
    })
);
Object.defineProperty(String.prototype, 1, { get: getter, set: setter, configurable: true });
try {
    console.log(read("a", 1), read("ab", 1));
} finally {
    delete String.prototype[1];
}

// The first lookup of a static accessor may have to create the getter.
const sizeGetter = lookupGetter(Map.prototype, "size");
console.log(typeof sizeGetter, sizeGetter === Object.getOwnPropertyDescriptor(Map.prototype, "size").get);
