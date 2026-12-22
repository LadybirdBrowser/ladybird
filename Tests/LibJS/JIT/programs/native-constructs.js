// Compiled code constructs a native constructor, the only callee its site saw, directly in a native frame, and so do
// the generic constructs of slow paths. What the constructs give, what they throw and the stacks of the errors they
// make must be the interpreter's, for every callee a site sees later and for other NewTargets.

function show(value) {
    if (value instanceof Error) return value.constructor.name + ": " + value.message;
    if (value instanceof Date) return "Date " + value.getTime();
    if (value instanceof Map) return "Map " + JSON.stringify([...value]);
    if (value instanceof Promise) return "Promise";
    if (typeof value === "object" && value !== null)
        return Object.prototype.toString.call(value) + " " + value.constructor.name;
    return String(value);
}

function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + show(e);
    }
}

// The caller of the native frame is the site, which the stack of an error shows.
function stackOf(message) {
    return new Error(message).stack;
}
for (let i = 0; i < 100; ++i) stackOf("warm");
console.log("stack", stackOf("hot"));

function makeDate(year, month, day) {
    return new Date(year, month, day);
}
for (let i = 0; i < 100; ++i) makeDate(2020, 1, i & 7);
console.log("date", show(makeDate(2024, 5, 6)), show(makeDate(2024, "x", 6)));

// An executor that throws rejects the promise; one that is no function makes the construct throw.
function makePromise(executor) {
    return new Promise(executor);
}
for (let i = 0; i < 100; ++i) makePromise(resolve => resolve(i));
makePromise(() => {
    throw new RangeError("from the executor");
}).catch(e => console.log("rejected", show(e)));
console.log(
    "promise",
    attempt(() => makePromise(1))
);

// Iterables reach the constructor from the slow path of the helper that makes empty maps.
function makeMap(iterable) {
    return new Map(iterable);
}
for (let i = 0; i < 100; ++i) makeMap(i & 1 ? [[i, i]] : undefined);
const throwingIterable = {
    [Symbol.iterator]() {
        throw new SyntaxError("from the iterator");
    },
};
console.log(
    "map",
    attempt(() => makeMap([[1, 2]])),
    attempt(() => makeMap(throwingIterable))
);

// Other callees at a site that saw only one take the generic construct.
class MyError extends Error {}
class MyMap extends Map {
    constructor() {
        super([[3, 4]]);
        this.tag = "tagged";
    }
}
function construct(C, value) {
    return new C(value);
}
for (let i = 0; i < 100; ++i) construct(Error, "warm");
const callees = [
    ["error", Error],
    ["type error", TypeError],
    ["date", Date],
    ["subclass of error", MyError],
    ["subclass of map", MyMap],
    ["proxy", new Proxy(Error, {})],
    ["proxy with construct trap", new Proxy(Error, { construct: () => ({ trapped: true }) })],
    ["bound", Error.bind(null, "bound")],
    ["non-constructor native", Math.max],
    ["arrow function", () => {}],
    ["number", 1],
];
for (const [name, callee] of callees)
    console.log(
        name,
        attempt(() => construct(callee, 0))
    );
console.log("prototype of subclass", Object.getPrototypeOf(construct(MyMap)) === MyMap.prototype);

// Reflect.construct gives the constructor another NewTarget.
function constructWithNewTarget(newTarget) {
    return Reflect.construct(Error, ["reflected"], newTarget);
}
for (let i = 0; i < 100; ++i) constructWithNewTarget(Error);
console.log(
    "new target",
    attempt(() => constructWithNewTarget(MyError)),
    constructWithNewTarget(MyError) instanceof MyError
);
