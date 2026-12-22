// A join of an object of length 0 gives the empty string without getting any element, whatever storage the object
// has, after the separator converted. Searches give false and -1 without converting the start index.

function join(array, separator) {
    return array.join(separator);
}
function classNames(flags) {
    const classes = [];
    for (const key in flags) if (flags[key]) classes.push(key);
    return classes.join(" ");
}
for (let i = 0; i < 20; ++i) {
    join([], ",");
    join(["a"], ",");
    classNames({ completed: i & 1, editing: false });
}

const emptied = [1, 2];
emptied.length = 0;
const popped = ["a"];
popped.pop();
const frozen = Object.freeze([]);
const sliced = [1].slice(1);
const empties = [[], new Array(0), emptied, popped, frozen, sliced, Array.from([])];
console.log(empties.map(array => JSON.stringify(join(array, "-"))).join());
console.log(empties.map(array => JSON.stringify(join(array))).join());
console.log(classNames({ completed: false, editing: false }), classNames({ completed: true, editing: true }));

// The separator converts first, and objects of length 0 that are no arrays join the same way.
const log = [];
const separator = {
    toString() {
        log.push("separator");
        return "+";
    },
};
console.log(
    JSON.stringify(join([], separator)),
    JSON.stringify(Array.prototype.join.call({ length: 0 }, "x")),
    log.join()
);
const lengthGetter = {
    get length() {
        log.push("length");
        return 0;
    },
};
console.log(JSON.stringify(Array.prototype.join.call(lengthGetter, separator)), log.join());
const proxy = new Proxy([], {
    get(target, key, receiver) {
        log.push(typeof key === "symbol" ? key.description : key);
        return Reflect.get(target, key, receiver);
    },
});
console.log(JSON.stringify(join(proxy, "-")), log.join());

// An array that gets elements joins them.
const growing = [];
console.log(JSON.stringify(join(growing, "-")));
growing.push("a", 1, true);
console.log(join(growing, "-"));

// Searches of empty arrays, of every storage, and of objects of length 0.
function includes(list, value, start) {
    return list.includes(value, start);
}
function indexOf(list, value, start) {
    return list.indexOf(value, start);
}
for (let i = 0; i < 20; ++i) {
    includes([], "a");
    indexOf([], "a");
    includes(["a"], "a");
    indexOf(["a"], "a");
}
const startLog = [];
const start = {
    valueOf() {
        startLog.push("start");
        return 0;
    },
};
console.log(empties.map(array => includes(array, undefined) + "/" + indexOf(array, undefined)).join());
console.log(empties.map(array => includes(array, "a", -5) + "/" + indexOf(array, "a", 5)).join());
console.log(includes([], NaN), indexOf([], NaN), includes([], "a", start), indexOf([], "a", start), startLog.join());
console.log(includes([NaN], NaN), indexOf([NaN], NaN), includes(["a"], "a", start), startLog.join());
console.log(Array.prototype.includes.call({ length: 0 }, "a"), Array.prototype.indexOf.call(lengthGetter, "a"));
console.log(includes(proxy, "a"), indexOf(proxy, "a"), log.join());
const grows = [];
console.log(includes(grows, 1), indexOf(grows, 1));
grows.push(0, 1);
console.log(includes(grows, 1), indexOf(grows, 1));
