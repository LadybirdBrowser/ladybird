// Values whose registers and code paths depend on what the code around them does: int32 values from narrow loads as
// indices, conversions of doubles at the ends of the int64 range, constant operands of calls, and loops with more values
// than registers.

const bytes = new Int8Array([-1, 0, 1, 127, -128, 3]);
const shorts = new Int16Array([-1, 0, 1, 32767, -32768, 3]);
const values = [10, 11, 12, 13, 14, 15];

function sumAtNarrowIndices(indices, elements) {
    let sum = 0;
    for (let i = 0; i < indices.length; ++i) {
        const element = elements[indices[i]];
        sum += element === undefined ? 1000 : element;
    }
    return sum;
}

function characterAt(string, indices) {
    let result = "";
    for (let i = 0; i < indices.length; ++i) result += string[indices[i]] ?? "-";
    return result;
}

const toInt32 = x => x | 0;
// Boxes the double as an int32 where it is one, which -0 is not.
const boxes = [];
const box = x => {
    boxes[0] = x * 1.5;
    return boxes[0];
};
const doubles = [0.5, -0.5, -0, NaN, Infinity, -Infinity];
for (const exponent of [31, 32, 52, 53, 62, 63, 64, 83, 84, 1000]) {
    const power = 2 ** exponent;
    const step = exponent > 52 ? 2 ** (exponent - 52) : 1;
    for (const x of [power, power - step, power + step, power * 1.5]) doubles.push(x, -x);
}

function takesFive(a, b, c, d, e) {
    return `${a} ${b} ${c} ${d} ${e} ${arguments.length}`;
}
function sloppyThis() {
    return this === globalThis;
}
function strictThis() {
    "use strict";
    return this;
}
function callWithConstants(x) {
    return takesFive(1, "two", undefined, x, null) + sloppyThis() + strictThis() + Math.max(3, x);
}
const closures = [1, 2, 3].map(x => y => x * 10 + y);
function callClosures(i) {
    return closures[i % 3](7) + closures[1](i);
}

function manyValues(n, a, b, c, d, e, f, g, h) {
    let x = a + 1,
        y = b + 2,
        z = c + 3,
        w = d + 4,
        total = 0;
    for (let i = 0; i < n; ++i) {
        for (let j = 0; j < 4; ++j) total = (total + ((i * j) ^ (total >> 3))) | 0;
        for (let j = i; j > 0; j -= 2) total = (total + (j & e)) | 0;
        if (i % 3 === 0) continue;
        total = (total + x + f) | 0;
    }
    return [total, x, y, z, w, a, b, c, d, e, f, g, h].join();
}

for (let i = 0; i < 3000; ++i) {
    sumAtNarrowIndices(bytes.subarray(1, 3), values);
    sumAtNarrowIndices(shorts.subarray(1, 3), values);
    characterAt("abcdef", bytes.subarray(1, 3));
    toInt32(i + 0.5);
    box(i + 0.5);
    callWithConstants(i);
    callClosures(i);
}
console.log(sumAtNarrowIndices(bytes, values), sumAtNarrowIndices(shorts, values));
console.log(characterAt("abcdef", bytes), characterAt("abçdéf\u1234", shorts));
console.log(doubles.map(toInt32).join());
console.log(doubles.map(x => (Object.is(box(x / 1.5), -0) ? "-0" : box(x / 1.5))).join());
console.log(callWithConstants(4), callWithConstants("x"), callClosures(5));
console.log(manyValues(500, 1, 2, 3, 4, 5, 6, 7, 8));
