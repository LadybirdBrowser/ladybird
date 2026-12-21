// Destructuring and loops that break close the iterators they got, which calls the `return` methods of the iterators.
// Compiled code skips the lookup of `return` for the iterators of arrays while the realm's array iterators have none.
// What destructuring and breaks see must be the interpreter's once the iterator prototypes get `return` methods. This
// is a file of its own, as a `return` method of %ArrayIteratorPrototype% stops the realm from watching for one for
// good once code gets compiled while it is there.

const show = value => {
    if (Array.isArray(value)) return "[" + value.map(show).join(",") + "]";
    return String(value);
};

function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

const map = new Map([
    [1, "a"],
    [2, "b"],
    [3, "c"],
]);
const set = new Set(["x", "y", "z"]);
const array = [4, 5, 6];

// `return` methods on the iterator prototypes, which destructuring and break call.
const calls = [];
const prototypes = [
    ["map", Object.getPrototypeOf(map.keys()), () => map],
    ["set", Object.getPrototypeOf(set.values()), () => set],
    ["array", Object.getPrototypeOf(array.values()), () => array.values()],
];
function firstAndBreak(iterable) {
    const [first] = iterable;
    for (const value of iterable) {
        if (value !== undefined) break;
    }
    return first;
}
for (const [name, , iterable] of prototypes) {
    let warm = 0;
    for (let i = 0; i < 1000; ++i) warm += show(firstAndBreak(iterable())).length;
    console.log(
        "before return",
        name,
        warm,
        attempt(() => firstAndBreak(iterable()))
    );
}
// The assignment of a `return` method discards the code that got the iterators of that kind through the runtime, so
// the function gets hot again with the method in place before the part that prints.
for (const [name, prototype, iterable] of prototypes) {
    prototype.return = function () {
        calls.push(name);
        return {};
    };
    let warm = 0;
    for (let i = 0; i < 1000; ++i) warm += show(firstAndBreak(iterable())).length;
    console.log(
        "return",
        name,
        warm,
        attempt(() => firstAndBreak(iterable())),
        calls.length
    );
    delete prototype.return;
}
