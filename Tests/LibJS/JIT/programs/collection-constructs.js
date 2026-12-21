// Compiled code makes the collections of new Map(), new Set(), new WeakMap() and new WeakSet() through runtime helpers,
// and leaves an iterable to the constructor. What the constructs give must be the interpreter's for every argument,
// for subclasses and other NewTargets, and where the prototypes or the adders change.

const show = value => {
    if (value instanceof Map || value instanceof Set) return value.constructor.name + " " + JSON.stringify([...value]);
    if (typeof value === "object" && value !== null)
        return Object.prototype.toString.call(value) + " " + (Object.getPrototypeOf(value) === null);
    return String(value);
};

function check(name, f, warmUp) {
    let sum = 0;
    for (let i = 0; i < 1000; ++i) sum += show(f(warmUp(i))).length;
    return (...args) => {
        let result;
        try {
            result = show(f(...args));
        } catch (e) {
            result = "threw " + e.constructor.name;
        }
        console.log(name, sum, result);
    };
}

const map = check(
    "map",
    x => new Map(x),
    i => (i % 3 === 0 ? null : undefined)
);
const set = check(
    "set",
    x => new Set(x),
    i => (i % 2 === 0 ? [i] : undefined)
);
const weakMap = check(
    "weak map",
    x => new WeakMap(x),
    () => undefined
);
const weakSet = check(
    "weak set",
    x => new WeakSet(x),
    () => undefined
);
const noArguments = check(
    "no arguments",
    () => [new Map(), new Set(), new WeakMap(), new WeakSet()].map(show).join(),
    () => undefined
);
const extra = check(
    "extra arguments",
    x => new Map(undefined, x),
    i => i
);

for (const f of [map, set, weakMap, weakSet, extra]) {
    f();
    f(null);
    f(undefined);
    f([]);
    f(1);
    f("ab");
}
map([[1, 2]]);
set(new Set([1, 2]));
const key = {};
weakMap([[key, 1]]);
weakSet([key]);
noArguments();

// Adders that change, and prototypes that change, before the warm code runs again.
const originalSet = Map.prototype.set;
Map.prototype.set = function (k, v) {
    return originalSet.call(this, k, v * 2);
};
map([[1, 2]]);
map();
Map.prototype.set = originalSet;
Set.prototype.add = 1;
set([1]);
set(undefined);
delete Set.prototype.add;
set(null);

// A constructor that is not the one the site saw.
let constructor = Map;
const either = check(
    "either",
    x => new constructor(x),
    () => undefined
);
either();
constructor = Set;
either();
constructor = function () {};
either();

// Calls of the constructors throw.
let callee = WeakSet;
const call = check(
    "call",
    () => {
        try {
            return callee();
        } catch (e) {
            return e.constructor.name;
        }
    },
    () => undefined
);
call();
callee = Map;
call();

// Subclasses, and Reflect.construct with another NewTarget, whose prototype the collection gets.
class Sub extends Map {}
function Other() {}
Other.prototype = { other: true };
const sub = check(
    "subclass",
    () => new Sub(),
    () => undefined
);
sub();
const reflected = check(
    "other new target",
    () => {
        const object = Reflect.construct(Map, [], Other);
        return [object instanceof Map, object.other, Map.prototype.has.call(object, 1)].join();
    },
    () => undefined
);
reflected();
Other.prototype = 1;
reflected();
