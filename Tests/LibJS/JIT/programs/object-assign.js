// Compiled code calls Object.assign of a new object and one source through a runtime helper that copies the properties
// of an ordinary source into the new object in one go, and calls the builtin for the rest. What the calls give, and the order of the steps that code can
// see, must be the interpreter's, also where a site that copied plain objects gets other kinds later.

const log = [];
const show = value => {
    if (typeof value !== "object" || value === null) return String(value);
    return Reflect.ownKeys(value)
        .map(key => String(key) + "=" + String(Object.getOwnPropertyDescriptor(value, key)?.value))
        .join(",");
};

function call(f, ...args) {
    try {
        return show(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

function copyOne(source) {
    return Object.assign({}, source);
}
function assignOne(target, source) {
    return Object.assign(target, source);
}
function assignTwo(target, first, second) {
    return Object.assign(target, first, second);
}
function assignThree(target, first, second, third) {
    return Object.assign(target, first, second, third);
}

let sum = 0;
for (let i = 0; i < 3000; ++i) {
    sum += copyOne({ a: i, b: 1 }).a;
    sum += assignOne({}, { a: i, b: 1 }).a;
    sum += assignTwo({ x: 0 }, { a: i }, { x: i & 7 }).x;
    sum += assignThree({}, { a: 1 }, null, { c: i & 3 }).c;
}
console.log("warm", sum);

// Kinds of targets and sources the warm-up never saw.
const symbol = Symbol("s");
const withSymbol = { [symbol]: "sym", a: 1 };
Object.defineProperty(withSymbol, "hidden", { value: 2, enumerable: false });
const withGetter = {
    a: 1,
    get b() {
        log.push("get b");
        return 2;
    },
};
const withSetter = {
    set a(value) {
        log.push("set a " + value);
    },
};
const proxy = new Proxy(
    { p: 1 },
    {
        ownKeys(target) {
            log.push("ownKeys");
            return Reflect.ownKeys(target);
        },
        get(target, key) {
            log.push("get " + String(key));
            return target[key];
        },
    }
);
const prototypeWithSetter = Object.create({
    set q(value) {
        log.push("inherited set q " + value);
    },
});
const many = {};
for (let i = 0; i < 80; ++i) many["k" + i] = i;
const deleted = { a: 1, b: 2, c: 3 };
delete deleted.b;

const cases = [
    ["symbols", () => assignOne({}, withSymbol)],
    ["copy symbols", () => copyOne(withSymbol)],
    ["copy getter", () => copyOne(withGetter)],
    ["copy proxy", () => copyOne(proxy)],
    ["copy array", () => copyOne([1, 2])],
    ["copy string", () => copyOne("ab")],
    ["copy number", () => copyOne(5)],
    ["copy null", () => copyOne(null)],
    ["copy many", () => Object.keys(copyOne(many)).length],
    ["copy deleted", () => copyOne(deleted)],
    ["existing target", () => assignOne({ a: 0, z: 1 }, { a: 2, b: 3 })],
    ["null source", () => assignOne({ a: 1 }, null)],
    ["getter one", () => assignOne({}, withGetter)],
    ["setter one", () => assignOne(withSetter, { a: 7 })],
    ["proxy one", () => assignOne({}, proxy)],
    ["self one", () => assignOne(deleted, deleted)],
    ["getter", () => assignTwo({}, { z: 0 }, withGetter)],
    ["setter", () => assignTwo(withSetter, { a: 5 }, { b: 6 })],
    ["proxy source", () => assignTwo({}, { z: 1 }, proxy)],
    ["inherited setter", () => assignOne(prototypeWithSetter, { q: 1, r: 2 })],
    ["frozen", () => assignOne(Object.freeze({ a: 1 }), { a: 2 })],
    ["sealed new key", () => assignTwo(Object.seal({ a: 1 }), { a: 2 }, { b: 3 })],
    ["non-extensible", () => assignOne(Object.preventExtensions({ a: 1 }), { a: 4 })],
    ["index keys", () => assignOne({}, { 1: "b", 0: "a", x: 1 })],
    ["array source", () => assignOne({}, [1, 2])],
    ["string source", () => assignTwo({}, "ab", 7)],
    ["array target", () => assignOne([], { length: 0, 0: "x" })],
    ["primitive target", () => typeof assignOne(1, { a: 1 })],
    ["undefined target", () => assignOne(undefined, {})],
    ["self", () => assignTwo(deleted, deleted, { d: 4 })],
    ["many", () => Object.keys(assignTwo({}, many, { k0: "first" })).length],
    ["deleted", () => assignOne({}, deleted)],
];
for (const [name, f] of cases) {
    log.length = 0;
    console.log(name, call(f), log.join(";"));
}

// Plain calls again after the rare ones: the same sites still copy.
let again = 0;
for (let i = 0; i < 1000; ++i) {
    again += copyOne({ a: i }).a;
    again += assignOne({}, { a: i }).a;
    again += assignTwo({}, { a: 1 }, { b: i }).b;
    again += assignThree({ c: 0 }, null, undefined, { c: 1 }).c;
}
console.log("again", again);

// A setter added to Object.prototype after the code was compiled runs for the properties the target lacks.
Object.defineProperty(Object.prototype, "late", {
    set(value) {
        log.push("late " + value);
    },
    configurable: true,
});
log.length = 0;
console.log("late setter", call(assignOne, {}, { late: 1, other: 2 }), log.join(";"));
log.length = 0;
console.log("late setter copy", call(copyOne, { late: 1, other: 2 }), log.join(";"));
delete Object.prototype.late;
console.log("after delete", call(assignOne, {}, { late: 3 }), call(copyOne, { late: 4 }));

// Both a cached length and a cached load must see the assignment.
function assignIndices(array, source) {
    const before = array[0] + array.length;
    Object.assign(array, source);
    return before + array[0] + array.length;
}
let assigned = 0;
for (let i = 0; i < 2000; ++i) assigned += assignIndices([i], [i + 1, i + 2]);
console.log("assigned indices", assigned);
