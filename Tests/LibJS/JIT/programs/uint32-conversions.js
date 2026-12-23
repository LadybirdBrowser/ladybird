// Conversions of the bits of uint32 values to their value by adding 2^32 to negative int32 values, comparisons of the
// results, and code that only looks like it.

function uint(value) {
    if (value >= 0) return value;
    return 4294967296 + value;
}
function uintIfNegative(value) {
    return value < 0 ? value + 4294967296 : value;
}
function wrongConstant(value) {
    return value >= 0 ? value : 4294967295 + value;
}

const words = new Uint16Array(4);
const integers = new Int32Array(4);
const functions = [
    (x, y) => uint(x | 0) < uint(y | 0),
    (x, y) => uintIfNegative(x | 0) >= uintIfNegative(y | 0),
    (x, y) => uint(x | 0) === uint(y | 0),
    (x, y) => (x | 0) < uint(y | 0),
    function compareElements(x, y) {
        words[1] = x;
        integers[1] = y;
        return uint(words[1]) > uint(integers[1]);
    },
    x => uint(x | 0) > uint(8),
    x => uint(x | 0) >= uint(-8),
    x => uint(x | 0) + 1,
    x => "" + uint(x | 0),
    x => wrongConstant(x | 0),
    x => 1 / uint(-x),
    x => uint(x + 0.5),
];
const values = [0, 1, -1, -2147483648, 2147483647, 5, -5];

function round(f) {
    const results = [];
    for (const x of values) {
        for (const y of values) results.push(f(x, y));
    }
    return results.map(Number).join();
}
functions.forEach((f, index) => {
    const first = round(f);
    for (let i = 0; i < 100; ++i) {
        const results = round(f);
        if (results !== first) throw new Error(`${index}: ${results} is not ${first}`);
    }
    for (const part of first.match(/.{1,100}/g)) console.log(index, part);
});
