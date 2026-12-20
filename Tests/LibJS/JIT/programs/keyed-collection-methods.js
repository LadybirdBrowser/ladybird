// Compiled code calls the methods of Map, Set, WeakMap and WeakSet that look up, add and remove entries, and the size
// getters of Map and Set, through runtime helpers without a native frame. Their results and the entries they leave
// must be the interpreter's for every kind of key, receivers that are no collection of the kind (or of a subclass)
// must throw like the builtins, and replaced methods and getters must be called.

const show = value => {
    if (Object.is(value, -0)) return "-0";
    if (typeof value === "symbol") return value.toString();
    if (typeof value === "object" && value !== null) return value.name ?? "object";
    return String(value);
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const objectKey = { name: "objectKey" };
const otherObject = { name: "otherObject" };
const uniqueSymbol = Symbol("unique");
const registeredSymbol = Symbol.for("registered");
const keys = [
    0,
    -0,
    1,
    1.5,
    NaN,
    -NaN,
    0 / 0,
    "1",
    "a",
    "a" + "b",
    "ab",
    true,
    null,
    undefined,
    10n,
    objectKey,
    otherObject,
    uniqueSymbol,
    registeredSymbol,
];

class CountingMap extends Map {}
class CountingSet extends Set {}
class CountingWeakMap extends WeakMap {}
class CountingWeakSet extends WeakSet {}

const receivers = () => [
    new Map([[1, "map"]]),
    new CountingMap([[1, "counting map"]]),
    new Set([1]),
    new CountingSet([1]),
    new WeakMap([[objectKey, "weak map"]]),
    new CountingWeakMap([[objectKey, "counting weak map"]]),
    new WeakSet([objectKey]),
    new CountingWeakSet([objectKey]),
    Object.create(Map.prototype),
    Object.create(Set.prototype),
    new Proxy(new Map(), {}),
    {},
    1,
    "map",
    undefined,
];

// Each check compiles calls of the builtin as a method of a collection of its kind from functions of their own, which
// warm up with object keys (and int32 keys, where the collection takes them), and then meet every key, and every
// receiver with the builtin as its method. The first shows what the call leaves in the collection.
function check(name, make, method, show_after = "", weak = false) {
    const value = method === "set" ? ', "value"' : "";
    const f = new Function(
        "collection",
        "key",
        `const result = collection.${method}(key${value}); return ${show_after || "result"};`
    );
    const g = new Function("receiver", "key", `return receiver.${method}(key${value});`);
    let sum = 0;
    for (let i = 0; i < 2000; ++i) {
        const key = i % 2 || weak ? (i % 3 ? objectKey : otherObject) : i % 7;
        const result = f(make(), key) + "" + g(make(), key);
        sum += result.length;
    }
    const results = keys.map(key => call(f, make(), key));
    const builtin = globalThis[name.split(" ")[0]].prototype[method];
    const withBuiltin = receiver => {
        const holder = typeof receiver === "object" ? receiver : Object.getPrototypeOf(receiver);
        Object.defineProperty(holder, method, { value: builtin, configurable: true });
        return receiver;
    };
    const others = receivers().map(receiver => {
        if (receiver !== undefined && receiver[method] !== builtin) withBuiltin(receiver);
        const result = call(g, receiver, 1) + "/" + call(g, receiver, objectKey);
        if (typeof receiver !== "object") delete Object.getPrototypeOf(receiver ?? 0)[method];
        return result;
    });
    console.log(name, sum, results.join(" "), "|", others.join(" "));
}

const contents = "[...collection.keys()].map(show).join()";
const map = new Map([
    [0, "zero"],
    [1, "one"],
    [NaN, "nan"],
    ["ab", "string"],
    [10n, "bigint"],
    [objectKey, "object"],
    [uniqueSymbol, "symbol"],
]);
check("Map get", () => map, "get");
check("Map has", () => map, "has");
check("Map delete", () => new Map(map), "delete", `result + "/" + collection.size + "/" + ${contents}`);
const set = new Set([0, 1, NaN, "ab", 10n, objectKey, uniqueSymbol]);
check("Set has", () => set, "has");
check("Set add", () => new Set(set), "add", `(result === collection) + "/" + ${contents}`);
check("Set delete", () => new Set(set), "delete", `result + "/" + ${contents}`);
const weakMap = new WeakMap([
    [objectKey, "object"],
    [uniqueSymbol, "symbol"],
]);
check("WeakMap get", () => weakMap, "get", "", true);
check("WeakMap has", () => weakMap, "has", "", true);
check(
    "WeakMap set",
    () => new WeakMap(),
    "set",
    `(result === collection) + "/" + collection.get(key) + "/" + collection.has(otherObject)`,
    true
);
const weakSet = new WeakSet([objectKey, uniqueSymbol]);
check("WeakSet has", () => weakSet, "has", "", true);
check(
    "WeakSet add",
    () => new WeakSet(),
    "add",
    `(result === collection) + "/" + collection.has(key) + "/" + collection.has(otherObject)`,
    true
);

// Calls without the key look up undefined; calls without the value of set store undefined.
const noKey = collection => collection.has();
const noValue = (collection, key) => collection.set(key).get(key);
let missing = "";
for (let i = 0; i < 2000; ++i) missing = noKey(new Set([undefined])) + "/" + noValue(new WeakMap(), objectKey);
console.log("missing arguments", missing, noKey(new Map()), noValue(new Map(), 1));

// The keys of maps and sets are canonical: -0 is stored as 0, and every NaN is the same.
const canonical = (map, set) => {
    map.set(-0, "minus zero");
    map.set(0 / 0, "nan");
    set.add(-0);
    set.add(-NaN);
    return [...map.keys()].map(show).join(",") + "/" + [...set].map(show).join(",");
};
let canonicalResult;
for (let i = 0; i < 2000; ++i) canonicalResult = canonical(new Map(), new Set());
console.log("canonical", canonicalResult);

// Methods replaced after the code was compiled are called.
const getOf = (map, key) => map.get(key);
for (let i = 0; i < 2000; ++i) getOf(map, i & 3);
const replacedMap = new Map([[1, "one"]]);
replacedMap.get = key => "replaced " + key;
console.log("replaced get", getOf(replacedMap, 1), getOf(map, 1));

// What compiled code adds stays in the collections across collections of garbage: weak entries for as long as their
// keys live.
const add = (map, set, weakMap, weakSet, key) => {
    const value = { name: "value of " + key.name };
    map.set(key, value);
    set.add(value);
    weakMap.set(key, value);
    weakSet.add(key);
};
const liveKeys = [];
const [strongMap, strongSet, weakMapForGc, weakSetForGc] = [new Map(), new Set(), new WeakMap(), new WeakSet()];
for (let i = 0; i < 2000; ++i) {
    const key = { name: "key " + i };
    if (i % 125 === 0) liveKeys.push(key);
    add(i % 2 ? strongMap : new Map(), i % 2 ? strongSet : new Set(), weakMapForGc, weakSetForGc, key);
}
gc();
console.log(
    "after gc",
    strongMap.size,
    strongSet.size,
    liveKeys.map(key => weakMapForGc.get(key).name + "/" + weakSetForGc.has(key) + "/" + strongMap.has(key)).join()
);

// The sizes count what is in the collections when they are read, also between changes in one function.
const sizes = (map, set) => {
    const before = map.size + set.size;
    map.set(before, 1);
    set.add(before);
    const middle = map.size * 100 + set.size;
    map.delete(0);
    set.delete(0);
    return before + "/" + middle + "/" + map.size + "/" + set.size;
};
let sizesResult;
for (let i = 0; i < 2000; ++i) sizesResult = sizes(new Map([[0, 0]]), new Set([0, 1]));
console.log("sizes", sizesResult, sizes(new CountingMap(), new CountingSet([0])));

const mapSize = collection => collection.size;
const setSize = collection => collection.size;
let sizeSum = 0;
for (let i = 0; i < 2000; ++i) sizeSum += mapSize(new Map([[i, i]])) + setSize(new Set([i, i + 1]));
console.log(
    "size",
    sizeSum,
    receivers()
        .map(receiver => call(mapSize, receiver) + "/" + call(setSize, receiver))
        .join(" ")
);

// A getter replaced after the code was compiled is called.
const sizeOf = map => map.size;
for (let i = 0; i < 2000; ++i) sizeOf(map);
const sizeGetter = Object.getOwnPropertyDescriptor(Map.prototype, "size");
Object.defineProperty(Map.prototype, "size", { get: () => "replaced size", configurable: true });
console.log("replaced size", sizeOf(map));
Object.defineProperty(Map.prototype, "size", sizeGetter);
console.log("restored size", sizeOf(map));
