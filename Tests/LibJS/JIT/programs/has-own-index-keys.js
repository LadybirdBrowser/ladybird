// Object.hasOwn and hasOwnProperty with int32 keys, hot, of objects whose indexed properties live in different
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
    ["frozen", Object.freeze([1, 2])],
];
const keys = [0, 1, 2, 3, 4, 5, 6, 7, -1, 100000];

function hasOwn(object, key) {
    return Object.hasOwn(object, key);
}
function hasOwnProperty(object, key) {
    return object.hasOwnProperty(key);
}

for (const [name, object] of objects) {
    const results = [];
    for (let round = 0; round < 300; ++round) {
        let line = "";
        for (const key of keys) line += (hasOwn(object, key) ? "1" : "0") + (hasOwnProperty(object, key) ? "1" : "0");
        if (round === 0) results.push(line);
        else if (line !== results[0]) throw new Error(`${name}: ${line} after ${results[0]}`);
    }
    console.log(`${name}: ${results[0]}`);
}
console.log(`proxy traps: ${traps.length > 0 && traps.every(key => typeof key === "string")}`);
