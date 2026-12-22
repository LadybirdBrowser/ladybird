// The call feedback of a builtin for its callback comes from all its callers, and a call site that passes a callback
// records it even where the builtin never calls it (empty arrays). Here only one caller of each builtin passes a
// non-empty array, so the builtin's own feedback saw a single callee, and every other site calls its own callback
// with what that site saw, never with what the builtin's feedback saw.

function show(value) {
    return Array.isArray(value) ? "[" + value.join(",") + "]" : String(value);
}
function attempt(f) {
    try {
        return show(f());
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

// Closures of one function that need a function environment, and one of another function with more bindings.
function makeAdder(k) {
    return function (x) {
        const add = () => x + k;
        return add();
    };
}
function makeSum(a, b, c) {
    return function (x) {
        const sum = () => x + a + b + c;
        return sum();
    };
}
const addOne = makeAdder(1);
const addTwo = makeAdder(2);
const sum = makeSum(10, 20, 30);
function mapAddOne(xs) {
    return xs.map(addOne);
}
function mapAddTwo(xs) {
    return xs.map(addTwo);
}
function mapSum(xs) {
    return xs.map(sum);
}

// A raw native function, and a site that passes another callee.
const boundScale = function (x) {
    return x * this.scale;
}.bind({ scale: 3 });
function filterParseFloat(xs) {
    return xs.filter(parseFloat);
}
function filterWith(xs, callback) {
    return xs.filter(callback);
}

for (let i = 0; i < 1000; ++i) {
    mapAddOne([i]);
    mapAddTwo([]);
    mapSum([]);
    filterParseFloat(["1.5", "0"]);
    filterWith([], boundScale);
}
console.log("closure of the same function", show(mapAddTwo([1])));
console.log("closure of another function", show(mapSum([1, 2])));
console.log("closure seen by the builtin", show(mapAddOne([1])));
console.log("bound callback", show(filterWith([1, 0, 2], boundScale)));
console.log("native callback at that site", show(filterWith(["0", "2.5", "x"], parseFloat)));
let deepest = 0;
function recurse(n) {
    deepest = n;
    return filterWith(["1", "0"], parseFloat).length + recurse(n + 1);
}
console.log(
    "native callback near a full stack",
    attempt(() => recurse(0)),
    deepest > 100
);
console.log("native callback after a full stack", show(filterWith(["3", "0"], parseFloat)));
