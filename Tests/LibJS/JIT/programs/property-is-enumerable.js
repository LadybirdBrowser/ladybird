// Test sharing own-property hits with a keyed read, and changing enumerability without moving a slot.
function testProperty(object, key) {
    const value = object[key];
    return (
        (value ? 1 : 0) +
        (Object.hasOwn(object, key) ? 2 : 0) +
        (Object.prototype.propertyIsEnumerable.call(object, key) ? 4 : 0) +
        (object.propertyIsEnumerable(key) ? 8 : 0)
    );
}
function enumerated(object) {
    let count = 0;
    for (const key in object) {
        if (object.propertyIsEnumerable(key)) ++count;
    }
    return count;
}
const symbol = Symbol();
const wide = {};
for (let i = 0; i < 256; ++i) wide["k" + i] = i;
const array = [1, , 2];
Object.defineProperty(array, 5, { value: 3 });
const getter = {
    get a() {
        return 1;
    },
    [symbol]: 1,
};
const hidden = Object.defineProperty({}, "a", { value: 2 });
const proto = Object.create({ a: 3 });
proto.b = 5;
const cases = [
    [getter, "a"],
    [getter, symbol],
    [hidden, "a"],
    [proto, "a"],
    [wide, "k7"],
    [array, 0],
    [array, 1],
    [array, 5],
    [array, "length"],
    [new Uint8Array(2), 0],
    [Object.freeze([1, 2]), 0],
    ["str", 2],
    ["str", "length"],
    [7, "toString"],
    [
        new Proxy(
            {},
            {
                getOwnPropertyDescriptor() {
                    return { configurable: true, enumerable: true };
                },
            }
        ),
        "a",
    ],
];
let sum = 0;
for (let i = 0; i < 1500; ++i) {
    const row = cases[i % cases.length];
    sum += testProperty(row[0], row[1]);
    sum += enumerated(proto);
    Object.defineProperty(wide, "k7", { enumerable: !!(i & 1) });
    sum += testProperty(wide, "k7");
}
print(sum);

const primitives = ["a😀", "", false, 7, 42n, Symbol()];
let coercions = 0;
const names = [
    "length",
    0,
    "0",
    -0,
    "-0",
    1,
    2,
    3,
    0n,
    {
        toString() {
            ++coercions;
            return "length";
        },
    },
];
let total = 0;
for (let i = 0; i < 200; ++i) {
    for (const primitive of primitives) {
        for (const key of names) total += testProperty(primitive, key);
    }
}
print(total, coercions);
