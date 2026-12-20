// Doubles stay in registers across nodes whose out of line code calls the runtime.
function probe(objects, strings, n) {
    let sum = 0.5;
    let product = 1.25;
    let list = [];
    for (let i = 0; i < n; i++) {
        const object = objects[i % objects.length];
        const scale = i * 0.25 + 0.125;
        sum += object.x * scale;
        const made = { a: i, b: scale };
        list.push(made.b);
        if (strings[i % strings.length] === "beta" + (i % 3)) product *= 1.0000001;
        if ("x" in object) sum -= scale * 0.5;
        sum += product * scale;
    }
    return sum + product + list.length;
}

function add(a, b) {
    return a + b;
}

function slowPaths(values, n) {
    let total = 0.75;
    let caught = 0;
    for (let i = 0; i < n; i++) {
        const weight = i * 0.5 + 0.25;
        const half = weight / 3;
        try {
            // Mostly numbers; sometimes a string, a BigInt pair, or a throwing object.
            const result = add(values[i % values.length], values[(i * 7) % values.length]);
            if (typeof result === "number") total += result * weight;
            else total += half;
        } catch (error) {
            caught++;
            total -= weight + half;
        }
        total += half;
    }
    return [total, caught];
}

const objects = [];
for (let i = 0; i < 12; i++) {
    const object = {};
    for (let j = 0; j < i; j++) object["p" + j] = j;
    object.x = i + 0.5;
    objects.push(object);
}
const strings = ["alpha", "beta0", "beta1", "beta" + 2, "gamma"];
const numbers = [1, 2.5, 3, 4.25, 5, 6.5, 7];
const thrower = {
    valueOf() {
        throw new Error("no");
    },
};
const mixed = [1, 2.5, 3, "s", 4.25, 10n, 20n, thrower, 5];

let out = [];
for (let round = 0; round < 60; round++) {
    out = [probe(objects, strings, 500), ...slowPaths(round < 40 ? numbers : mixed, 500)];
}
console.log(out.join(" "));
