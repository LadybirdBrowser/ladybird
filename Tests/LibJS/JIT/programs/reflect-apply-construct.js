// Compiled code calls the target of Reflect.apply directly, inlining it for known argument lists, constructs the
// target of Reflect.construct through the runtime directly, and leaves other calls to the builtins. What they return or throw must be the
// interpreter's for every kind of target and argument list, also when the targets change after the code was compiled.

const log = [];
function add(a, b) {
    return a + b + (this && this.x !== undefined ? this.x : 0);
}
function count() {
    return arguments.length;
}
class Point {
    constructor(x, y) {
        this.x = x;
        this.y = y;
    }
    sum() {
        return this.x + this.y;
    }
}
class Point3 extends Point {
    constructor(x, y, z) {
        super(x, y);
        this.z = z;
    }
    sum() {
        return super.sum() + this.z;
    }
}
function ReturnsObject() {
    return { returned: true, sum: () => "returned" };
}
const arrow = (a, b) => a * b;

function show(value) {
    if (value === undefined) return "undefined";
    if (value === null) return "null";
    if (typeof value === "object") return value.sum ? "object " + value.sum() : "object " + Object.keys(value);
    return String(value);
}
function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const arrayLike = { length: 2, 0: 3, 1: 4 };
const withGetter = [1, 2];
Object.defineProperty(withGetter, 1, {
    get() {
        log.push("element getter");
        return 20;
    },
});
const holey = [1, , 3];
const proxyList = new Proxy([5, 6], {
    get(target, key) {
        log.push("list get " + String(key));
        return target[key];
    },
});
const long = Array.from({ length: 40 }, (_, i) => i);

const applyLists = () => [[1, 2], [], arrayLike, withGetter, holey, proxyList, long, null, undefined, 1, "ab"];
const applyTargets = () => [add, count, arrow, Math.max, Point, 1, null, {}];
const self = { x: 100 };

function reflectApply(target, list) {
    return Reflect.apply(target, self, list);
}
function functionApply(target, list) {
    return target.apply(self, list);
}
function applyLiteral(i) {
    return Reflect.apply(add, self, [i, 1]) + Reflect.apply(count, null, [i, i, i]);
}

let warm = 0;
for (let i = 0; i < 3000; ++i) {
    warm += reflectApply(add, [i, 1]) + functionApply(add, [i, 2]) + applyLiteral(i);
}
console.log("warm apply", warm);
for (const target of applyTargets()) {
    console.log(
        "apply",
        typeof target === "function" ? target.name : String(target),
        applyLists()
            .map(list => attempt(() => reflectApply(target, list)) + "/" + attempt(() => functionApply(target, list)))
            .join(" ")
    );
}
console.log("log", log.splice(0).join(", "));
console.log(
    "few and many arguments",
    attempt(() => Reflect.apply()),
    attempt(() => Reflect.apply(add)),
    attempt(() => Reflect.apply(add, self)),
    attempt(() => Reflect.apply(add, self, [1, 2], "extra"))
);

const constructLists = () => [[1, 2], [], arrayLike, withGetter, holey, proxyList, long.slice(0, 3), null, 1];
const constructTargets = () => [Point, Point3, ReturnsObject, add, arrow, Math.max, Array, 1];
function reflectConstruct(target, list) {
    return Reflect.construct(target, list);
}
function reflectConstructWithNewTarget(target, list, newTarget) {
    return Reflect.construct(target, list, newTarget);
}
function constructLiteral(i) {
    return Reflect.construct(Point, [i, 1]).sum() + Reflect.construct(Point3, [i, 1, 2]).z;
}
warm = 0;
for (let i = 0; i < 3000; ++i) {
    warm +=
        reflectConstruct(Point, [i, 1]).x + constructLiteral(i) + reflectConstructWithNewTarget(Point, [i, 1], Point).y;
}
console.log("warm construct", warm);
for (const target of constructTargets()) {
    console.log(
        "construct",
        typeof target === "function" ? target.name : String(target),
        constructLists()
            .map(list => attempt(() => reflectConstruct(target, list)))
            .join(" ")
    );
}
console.log("log", log.splice(0).join(", "));
console.log(
    "new targets",
    attempt(() => reflectConstructWithNewTarget(Point, [1, 2], Point3)),
    Object.getPrototypeOf(reflectConstructWithNewTarget(Point, [1, 2], Point3)) === Point3.prototype,
    attempt(() => reflectConstructWithNewTarget(Point, [1, 2], undefined)),
    attempt(() => reflectConstructWithNewTarget(Point, [1, 2], arrow)),
    attempt(() => Reflect.construct()),
    attempt(() => Reflect.construct(Point))
);

// Targets that change inside compiled loops.
function changingTargets(n) {
    const results = [];
    let target = add;
    let constructor = Point;
    for (let i = 0; i < n; ++i) {
        results.push(Reflect.apply(target, self, [i, 1]) + ":" + Reflect.construct(constructor, [i, 1]).sum());
        if (i === 3) target = count;
        if (i === 5) constructor = Point3;
    }
    return results.join(" ");
}
for (let i = 0; i < 100; ++i) changingTargets(8);
console.log("changing targets", changingTargets(8));

// Builtins replaced after the code was compiled.
function both(i) {
    return Reflect.apply(add, self, [i, 1]) + ":" + show(Reflect.construct(Point, [i, 1]));
}
for (let i = 0; i < 3000; ++i) both(i);
console.log("before replacing", both(1));
const [apply, construct] = [Reflect.apply, Reflect.construct];
Reflect.apply = () => "replaced apply";
Reflect.construct = () => "replaced construct";
console.log("after replacing", both(1));
Reflect.apply = apply;
Reflect.construct = construct;
console.log("restored", both(1));
