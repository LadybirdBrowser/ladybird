// Object.hasOwn and hasOwnProperty with int32 and string keys, hot, of objects whose indexed properties live in different
// storage or come from elsewhere: elements of packed and holey arrays, holes whose prototype has the index, sparse
// objects, typed arrays, String objects, arguments objects and proxies. Negative keys name no index.

const proto = [];
proto[1] = "inherited";
const holeyWithProto = [0, , 2];
Object.setPrototypeOf(holeyWithProto, proto);

const typed = new Int8Array(3);
const traps = [];
const proxy = new Proxy([1, 2], {
    getOwnPropertyDescriptor(target, key) {
        traps.push(key);
        return Reflect.getOwnPropertyDescriptor(target, key);
    },
});
function argumentsOf() {
    return arguments;
}
function strictArgumentsOf() {
    "use strict";
    return arguments;
}
const big = [];
big[100000] = 1;

const objects = [
    ["packed", [1, 2, 3, 4, 5]],
    ["holey", [1, , 3, , 5]],
    ["holey with prototype", holeyWithProto],
    ["sparse", { 0: 1, 1: 2, 5: 3 }],
    ["sparse array", big],
    ["typed", typed],
    ["string", new String("abc")],
    ["arguments", argumentsOf(1, 2, 3)],
    ["strict arguments", strictArgumentsOf(1, 2, 3)],
    ["proxy", proxy],
    ["empty", []],
    ["unallocated", new Array(200)],
    ["sealed holes", Object.seal([1, , 3])],
    ["frozen holes", Object.freeze([1, , 3])],
    ["hidden", Object.defineProperty([1, 2, 3], 1, { enumerable: false })],
    ["frozen", Object.freeze([1, 2])],
];
const keys = [0, 1, 2, 3, 4, 5, 6, 7, -1, 100000, "0", "1", "2", "9", "00", "0\0", "-0", "length"];

function hasOwn(object, key) {
    return Object.hasOwn(object, key);
}
function hasOwnProperty(object, key) {
    return object.hasOwnProperty(key);
}
function enumerable(object, key) {
    return object.propertyIsEnumerable(key);
}
function has(object, key) {
    return key in object;
}

for (const [name, object] of objects) {
    const results = [];
    for (let round = 0; round < 300; ++round) {
        let line = "";
        for (const key of keys)
            line +=
                (hasOwn(object, key) ? "1" : "0") +
                (hasOwnProperty(object, key) ? "1" : "0") +
                (enumerable(object, key) ? "1" : "0") +
                (has(object, key) ? "1" : "0");
        if (round === 0) results.push(line);
        else if (line !== results[0]) throw new Error(`${name}: ${line} after ${results[0]}`);
    }
    console.log(`${name}: ${results[0]}`);
}
console.log(`proxy traps: ${traps.length > 0 && traps.every(key => typeof key === "string")}`);

function lengthTests(value) {
    return (
        (Object.hasOwn(value, "length") ? 1 : 0) +
        (value.hasOwnProperty("length") ? 2 : 0) +
        (value.propertyIsEnumerable("length") ? 4 : 0) +
        ("length" in value ? 8 : 0)
    );
}
const lengthReceivers = [
    [],
    Object.freeze([1]),
    { length: 1 },
    Object.defineProperty({}, "length", { value: 1 }),
    Object.create({ length: 1 }),
    new Uint8Array(4),
    new String("x"),
    function sample(x) {},
    new Proxy([], {}),
];
let lengthSum = 0;
for (let i = 0; i < 2000; ++i) lengthSum += lengthTests(lengthReceivers[i % lengthReceivers.length]);
console.log("length", lengthSum);
