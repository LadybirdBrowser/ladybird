// The array builtins that take a callback are written in JavaScript, and compiled code inlines them with their
// callback. What they do must be what the interpreter does for every receiver and callback: the length is read once,
// holes are skipped by HasProperty except by find*, the callback gets (value, index, array) and thisArg, and the
// callback may change the array at any point of the loop, throw, or meet a receiver the code was not compiled for.

function show(value) {
    if (Array.isArray(value)) {
        let text = "[";
        for (let i = 0; i < value.length; ++i) text += (i ? "," : "") + (i in value ? show(value[i]) : "_");
        return text + "]";
    }
    if (typeof value === "string") return JSON.stringify(value);
    if (typeof value === "object" && value !== null) return "{" + Object.keys(value).join(",") + "}";
    return String(value);
}

// The callback of most cases: it logs what it gets, carries out the plan at its index, and answers for the method
// that runs. It stays the same function, so the code that inlined it while warming up meets the plans later.
let method = "";
let plan = null;
let stopAt = -1;
let log = [];
let calls = 0;
function step(value, index, array) {
    "use strict";
    ++calls;
    log.push(index + ":" + show(value));
    if (plan !== null && index === plan.at) {
        mutate(array, plan.kind);
        if (plan.kind === "throw") throw new Error("thrown at " + index);
    }
    if (method === "every") return index !== stopAt;
    if (method === "map") return typeof value === "number" ? value + 1 : value;
    if (method === "filter") return index % 2 === 0;
    return index === stopAt;
}
function reducer(accumulator, value, index, array) {
    "use strict";
    ++calls;
    log.push(index + ":" + show(value));
    if (plan !== null && index === plan.at) {
        mutate(array, plan.kind);
        if (plan.kind === "throw") throw new Error("thrown at " + index);
    }
    return accumulator + "," + show(value);
}

const withGetterAt3 = Object.create(Array.prototype, {
    3: {
        get() {
            return "proto3";
        },
    },
});
function mutate(array, kind) {
    switch (kind) {
        case "push":
            array.push(60, 70);
            break;
        case "pop":
            array.pop();
            break;
        case "truncate":
            array.length = 1;
            break;
        case "clear":
            array.length = 0;
            break;
        case "delete":
            delete array[3];
            break;
        case "double":
            array[3] = 3.5;
            break;
        case "object":
            array[3] = { o: 1 };
            break;
        case "hole":
            array[9] = "far";
            break;
        case "shift":
            array.shift();
            break;
        case "unshift":
            array.unshift(5);
            break;
        case "prototype":
            delete array[3];
            Object.setPrototypeOf(array, withGetterAt3);
            break;
        case "freeze":
            Object.freeze(array);
            break;
    }
}

// Each method has its own call site, which warms up with packed int32 arrays and the callback above.
const callers = {
    forEach: (array, callback, thisArg) => array.forEach(callback, thisArg),
    map: (array, callback, thisArg) => array.map(callback, thisArg),
    filter: (array, callback, thisArg) => array.filter(callback, thisArg),
    some: (array, callback, thisArg) => array.some(callback, thisArg),
    every: (array, callback, thisArg) => array.every(callback, thisArg),
    find: (array, callback, thisArg) => array.find(callback, thisArg),
    findIndex: (array, callback, thisArg) => array.findIndex(callback, thisArg),
    findLast: (array, callback, thisArg) => array.findLast(callback, thisArg),
    findLastIndex: (array, callback, thisArg) => array.findLastIndex(callback, thisArg),
};
const reducers = {
    reduce: (array, callback) => array.reduce(callback),
    reduceInitial: (array, callback) => array.reduce(callback, "init"),
    reduceRight: (array, callback) => array.reduceRight(callback),
    reduceRightInitial: (array, callback) => array.reduceRight(callback, "init"),
};
const methods = Object.keys(callers);

function run(name, f, ...args) {
    method = name;
    log = [];
    let result;
    try {
        result = show(f(...args));
    } catch (e) {
        result = "threw " + e.constructor.name + (e.message.startsWith("thrown") ? " " + e.message : "");
    }
    return result + " <" + log.join(" ") + ">";
}

for (let i = 0; i < 300; ++i) {
    for (const name of methods) {
        method = name;
        log = [];
        callers[name]([i, 1, 2, 3, 4], step);
    }
    for (const name of Object.keys(reducers)) {
        log = [];
        reducers[name]([i, 1, 2, 3], reducer);
    }
}
console.log("warm calls", calls);

// A callback that changes the array at every index of the loop, in every way.
const kinds = [
    "push",
    "pop",
    "truncate",
    "clear",
    "delete",
    "double",
    "object",
    "hole",
    "shift",
    "unshift",
    "prototype",
    "freeze",
    "throw",
];
for (const name of methods) {
    for (const kind of kinds) {
        const results = [];
        for (let at = 0; at < 5; ++at) {
            plan = { at, kind };
            results.push(run(name, callers[name], [10, 20, 30, 40, 50], step));
        }
        console.log(name, kind, results.join(" | "));
    }
}
for (const name of Object.keys(reducers)) {
    for (const kind of kinds) {
        const results = [];
        for (let at = 0; at < 5; ++at) {
            plan = { at, kind };
            results.push(run(name, reducers[name], [10, 20, 30, 40, 50], reducer));
        }
        console.log(name, kind, results.join(" | "));
    }
}
plan = null;

// The answer that ends the loop early, at every index.
for (const name of methods) {
    const results = [];
    for (stopAt = 0; stopAt < 5; ++stopAt) results.push(run(name, callers[name], [10, 20, 30, 40, 50], step));
    console.log(name, "stop", results.join(" | "));
}
stopAt = -1;

// Receivers the sites were not compiled for.
const proxyLog = [];
const proxied = new Proxy([1, 2, 3], {
    has(target, key) {
        proxyLog.push("has " + String(key));
        return Reflect.has(target, key);
    },
    get(target, key, receiver) {
        proxyLog.push("get " + String(key));
        return Reflect.get(target, key, receiver);
    },
});
let lengthReads = 0;
const arrayLike = {
    get length() {
        ++lengthReads;
        return 3;
    },
    0: "a",
    2: "c",
};
class Subclass extends Array {}
const receivers = [
    [1, , 3, , 5],
    [1.5, 2.5, 3.5],
    [{ a: 1 }, "s", null, undefined],
    [],
    [, , ,],
    Subclass.of(1, 2, 3),
    proxied,
];
for (const name of methods) {
    for (const receiver of receivers) console.log(name, show(receiver), run(name, callers[name], receiver, step));
    console.log(name, "proxy traps", proxyLog.splice(0).join(" "));
    const prototypeMethod = Array.prototype[name];
    for (const receiver of [arrayLike, "str", new Int8Array([1, 2, 3]), new Float64Array([0.5, -0]), 7, { length: -1 }])
        console.log(
            name,
            "call",
            show(receiver),
            run(name, (r, f) => prototypeMethod.call(r, f), receiver, step)
        );
    console.log(name, "length reads", lengthReads);
    for (const receiver of [null, undefined])
        console.log(
            name,
            "call",
            show(receiver),
            run(name, (r, f) => prototypeMethod.call(r, f), receiver, step)
        );
}
for (const name of Object.keys(reducers)) {
    for (const receiver of receivers) console.log(name, show(receiver), run(name, reducers[name], receiver, reducer));
    console.log(name, "proxy traps", proxyLog.splice(0).join(" "));
    for (const receiver of [[], [, ,], ["only"], [, "only", ,]])
        console.log(name, show(receiver), run(name, reducers[name], receiver, reducer));
}

// Callbacks of every kind, at the warmed up sites.
const thisArgs = [undefined, null, 7, "s", { k: 1 }];
function sloppyThis() {
    log.push(typeof this + ":" + (this === globalThis ? "global" : show(this)));
    return false;
}
function strictThis() {
    "use strict";
    log.push(typeof this + ":" + show(this));
    return false;
}
const bound = step.bind({ bound: true });
const callbacks = [
    ["arrow", value => typeof value === "number" && value > 1],
    ["bound", bound],
    ["String", String],
    ["Boolean", Boolean],
    ["Number", Number],
    ["Array.isArray", Array.isArray],
    ["proxy", new Proxy(step, {})],
    ["class", class {}],
    ["not callable", {}],
    ["missing", undefined],
];
for (const name of methods) {
    for (const [label, callback] of callbacks)
        console.log(name, label, run(name, callers[name], [0, 1, 2, ""], callback));
    for (const thisArg of thisArgs) {
        console.log(name, "sloppy this", show(thisArg), run(name, callers[name], [1, 2], sloppyThis, thisArg));
        console.log(name, "strict this", show(thisArg), run(name, callers[name], [1, 2], strictThis, thisArg));
    }
    // The length is read before the callback is checked.
    lengthReads = 0;
    const prototypeMethod = Array.prototype[name];
    console.log(
        name,
        "not callable",
        run(name, () => prototypeMethod.call(arrayLike, {}), null),
        "reads",
        lengthReads
    );
}
for (const name of Object.keys(reducers)) {
    for (const [label, callback] of callbacks)
        console.log(name, label, run(name, reducers[name], [0, 1, 2, ""], callback));
}

// Sites that warm up with one callback and then meet others, and callbacks that are closures of one function.
function mapWith(array, callback) {
    return array.map(callback);
}
let mapped = "";
for (let i = 0; i < 300; ++i) mapped = show(mapWith([i, 1], x => x * 2));
console.log("closure", mapped);
for (const offset of [1, 2, 3]) console.log("closures", show(mapWith([1, 2], x => x + offset)));
console.log("then String", show(mapWith([1, 2.5, -0], String)));
console.log("then bound", show(mapWith([1, 2], bound)));
console.log("then arrow again", show(mapWith([1, 2], x => x * 2)));

// Nested and recursive calls of the builtins from their own callbacks.
function nested(array) {
    return array.map(row => row.filter(x => x % 2).reduce((a, b) => a + b, 0));
}
let nestedResult = "";
for (let i = 0; i < 300; ++i)
    nestedResult = show(
        nested([
            [1, 2, 3],
            [i, 5],
        ])
    );
console.log("nested", nestedResult);
function deep(value, depth) {
    return depth === 0 ? value : [value, value].map(v => deep(v + 1, depth - 1)).reduce((a, b) => a + b);
}
console.log("recursive", deep(1, 6));

// A callback that collects garbage, or allocates a lot, during the loop.
const big = [];
for (let i = 0; i < 64; ++i) big.push(i);
console.log(
    "allocating",
    big
        .map(x => [x, { x }, "s" + x])
        .filter(x => x[0] % 3 === 0)
        .map(x => x[2])
        .join("")
);
if (typeof gc === "function") console.log("collecting", big.map(x => (x === 32 ? (gc(), x) : x)).length);

// sort with a comparator: the comparator's calls, its exceptions, its changes to the array, and its kinds.
const sortLog = [];
function compareLogged(a, b) {
    sortLog.push(show(a) + show(b));
    return a - b;
}
function sortWith(array, comparator) {
    try {
        return show(array.sort(comparator));
    } catch (e) {
        return "threw " + e.constructor.name + " " + show(array);
    }
}
let sorted = "";
for (let i = 0; i < 300; ++i) sorted = sortWith([3, 1, i, 2], (a, b) => a - b);
console.log("sort warm", sorted);
console.log("sort logged", sortWith([5, 3, 4, 1, 2], compareLogged), sortLog.length);
const comparators = [
    ["NaN", () => NaN],
    ["strings", (a, b) => String(b).localeCompare(String(a))],
    ["valueOf", (a, b) => ({ valueOf: () => b - a })],
    ["boolean", (a, b) => a > b],
    ["bound", compareLogged.bind(null)],
    ["proxy", new Proxy(compareLogged, {})],
    ["class", class {}],
    ["Math.max", Math.max],
    [
        "throws",
        (a, b) => {
            if (a === 4 || b === 4) throw new Error("thrown");
            return a - b;
        },
    ],
];
for (const [label, comparator] of comparators) console.log("sort", label, sortWith([5, 3, 4, 1, 2], comparator));
console.log("sort not callable", sortWith([2, 1], {}), sortWith([2, 1], null));
console.log(
    "sort holes",
    sortWith([3, , undefined, 1, , 2], (a, b) => a - b)
);
let comparisons = 0;
const shrinking = [5, 4, 3, 2, 1, 0];
console.log(
    "sort shrinking",
    sortWith(shrinking, (a, b) => {
        if (++comparisons === 3) shrinking.length = 2;
        return a - b;
    })
);
const growing = [5, 4, 3, 2, 1, 0];
comparisons = 0;
console.log(
    "sort growing",
    sortWith(growing, (a, b) => {
        if (++comparisons === 3) growing.push(-1, -2);
        return a - b;
    })
);
const changing = [5, 4, 3, 2, 1, 0];
comparisons = 0;
console.log(
    "sort changing",
    sortWith(changing, (a, b) => {
        if (++comparisons === 3) changing[0] = "x";
        return a - b;
    })
);
console.log(
    "sort recursive",
    sortWith([[3, 1], [2], [1, 0, 2]], (a, b) => {
        a.sort((x, y) => x - y);
        b.sort((x, y) => y - x);
        return a.length - b.length;
    })
);
console.log(
    "sort proxy",
    show(Array.prototype.sort.call(new Proxy([3, 1, 2], {}), (a, b) => a - b)),
    show(Array.prototype.sort.call({ length: 3, 0: "b", 2: "a" }, (a, b) => (a < b ? -1 : 1)))
);
const sortBig = [];
for (let i = 0; i < 200; ++i) sortBig.push((i * 7919) % 211);
console.log("sort big", sortWith(sortBig, (a, b) => a - b).slice(0, 40));
console.log(
    "sort stable",
    show(["b1", "a1", "b2", "a2", "c1", "a3"].sort((x, y) => (x[0] < y[0] ? -1 : x[0] > y[0] ? 1 : 0)).map(x => x))
);

// Last, since it changes the realm for good: an element of Array.prototype shows through holes.
Array.prototype[1] = "proto1";
for (const name of methods) console.log(name, "prototype element", run(name, callers[name], [0, , 2], step));
for (const name of Object.keys(reducers))
    console.log(name, "prototype element", run(name, reducers[name], [0, , 2], reducer));
console.log(
    "sort prototype element",
    sortWith([3, , 1], (a, b) => (a < b ? -1 : 1))
);
