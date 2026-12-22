// Compiled code calls Object.getOwnPropertyDescriptor through a runtime helper that reads properties of ordinary
// objects and makes the descriptor with a shape the realm has made, and calls the builtin for the rest. What the calls
// give must be the interpreter's, also where a site that saw plain objects gets other kinds later.

const log = [];
const show = descriptor => {
    if (descriptor === undefined) return "undefined";
    return Object.entries(descriptor)
        .map(([field, value]) => field + "=" + (typeof value === "function" ? value.name : String(value)))
        .join(",");
};
function describe(object, key) {
    return Object.getOwnPropertyDescriptor(object, key);
}
function call(object, key) {
    try {
        return show(describe(object, key));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function getter() {
    return 1;
}
const plain = { a: 1, b: 2 };
let sum = 0;
for (let i = 0; i < 3000; ++i) {
    sum += describe(plain, i & 1 ? "a" : "b").value;
    sum += describe({ c: i }, "c").value;
    sum += describe(plain, "missing") === undefined ? 1 : 0;
}
console.log("warm", sum);

const symbol = Symbol("s");
const withAccessors = {
    get g() {
        return 1;
    },
    set s(value) {},
    [symbol]: "sym",
    7: "seven",
};
Object.defineProperty(withAccessors, "pair", { get: getter, set: getter });
Object.defineProperty(withAccessors, "fixed", { value: 3 });
const proxy = new Proxy(
    { p: 1 },
    {
        getOwnPropertyDescriptor(target, key) {
            log.push("trap " + String(key));
            return Reflect.getOwnPropertyDescriptor(target, key);
        },
    }
);
function named() {}
const cases = [
    ["getter", withAccessors, "g"],
    ["setter", withAccessors, "s"],
    ["pair", withAccessors, "pair"],
    ["fixed", withAccessors, "fixed"],
    ["symbol", withAccessors, symbol],
    ["index", withAccessors, 7],
    ["index string", withAccessors, "7"],
    ["object key", withAccessors, { toString: () => "fixed" }],
    ["frozen", Object.freeze({ a: 1 }), "a"],
    ["array length", [1, 2, 3], "length"],
    ["array index", [1, 2, 3], 2],
    ["function name", named, "name"],
    ["function prototype", named, "prototype"],
    ["builtin", Math, "max"],
    ["string", "abc", 1],
    ["string length", "abc", "length"],
    ["number", 5, "a"],
    ["undefined", undefined, "a"],
    ["proxy", proxy, "p"],
    ["inherited", Object.create(plain), "a"],
];
for (const [name, object, key] of cases) {
    log.length = 0;
    console.log(name, call(object, key), log.join(";"));
}

let again = 0;
for (let i = 0; i < 1000; ++i) {
    again += describe(plain, "a").value;
    again += describe(withAccessors, "pair").get === getter ? 1 : 0;
}
console.log("again", again);
