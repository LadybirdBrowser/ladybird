// Exercise the same keyed loads and stores while the cache grows from a few entries to a hash table
// and then stops tracking individual keys. Keep using the original objects after each transition.
function update(object, key, value) {
    const previous = object[key];
    object[key] = value;
    return (previous ?? 0) + object[key];
}

const symbol = Symbol("x");
const keys = ["x", "y", symbol];
const objects = [];
for (let i = 0; i < 16; ++i) objects.push({ ["p" + i]: i, x: 1, y: 2, [symbol]: 3 });

function exercise() {
    let sum = 0;
    for (let i = 0; i < 2000; ++i) sum += update(objects[i % objects.length], keys[i % keys.length], i);
    return sum;
}

print(exercise());
let sum = 0;
for (let i = 0; i < 2048; ++i) sum += update({}, "key" + i, i);
print(sum);
print(exercise());

delete objects[0].x;
Object.defineProperty(objects[1], "y", {
    get() {
        return this.x;
    },
    set(value) {
        this.x = value + 1;
    },
});
print(exercise());
