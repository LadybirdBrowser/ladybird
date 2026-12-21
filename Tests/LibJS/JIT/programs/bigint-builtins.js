// Compiled code calls BigInt(value), BigInt.asIntN and BigInt.asUintN
// without a native frame for numbers and BigInts. Their results and
// errors must be those of the builtins for every value, and a replaced
// builtin or another callee runs instead.

// Prints the values in lines short enough for the shell to print whole.
function print(label, values) {
    for (let i = 0; i < values.length; i += 12)
        console.log(
            label,
            values
                .slice(i, i + 12)
                .map(String)
                .join()
        );
}

function attempt(f) {
    try {
        return f();
    } catch (error) {
        return error.name;
    }
}

function bigIntOf(value) {
    return BigInt(value);
}

const values = [
    0,
    -0,
    1,
    -1,
    2 ** 31,
    -(2 ** 31) - 1,
    2 ** 53,
    1e21,
    -1.5e300,
    0.5,
    NaN,
    Infinity,
    0n,
    -(2n ** 70n),
    "12",
    " 0x1f ",
    "1.5",
    "",
    true,
    false,
    null,
    undefined,
    Symbol.iterator,
    { valueOf: () => 7 },
    { valueOf: () => 7n },
    { valueOf: () => 7.5 },
];

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 260; ++i) results.push(attempt(() => bigIntOf(values[i % values.length])));
    print("BigInt", results);
}

function asIntN(bits, value) {
    return BigInt.asIntN(bits, value);
}

function asUintN(bits, value) {
    return BigInt.asUintN(bits, value);
}

const bitCounts = [0, 1, 7, 8, 32, 63, 64, 65, 128, -1, 1.5, "8", 2 ** 53, undefined];
const bigints = [0n, 1n, -1n, 127n, 128n, -129n, 2n ** 63n, -(2n ** 63n) - 1n, 2n ** 64n + 5n, 3, "5", true];

for (let round = 0; round < 3; ++round) {
    const results = [];
    for (let i = 0; i < 300; ++i) {
        const bits = bitCounts[i % bitCounts.length];
        const value = bigints[(i * 5) % bigints.length];
        results.push(
            attempt(() => asIntN(bits, value)),
            attempt(() => asUintN(bits, value))
        );
    }
    print("asN", results);
}

// Conversions that run code.
let conversions = 0;
const bitsObject = {
    valueOf() {
        ++conversions;
        return 8;
    },
};
const bigintObject = {
    valueOf() {
        ++conversions;
        return 300n;
    },
};
print("asN converted", [asIntN(bitsObject, bigintObject), asUintN(bitsObject, bigintObject), conversions]);

// 64-bit arithmetic.
let x = 0x123456789abcdefn;
let sum = 0n;
for (let i = 0; i < 2000; ++i) {
    x = asUintN(64, x * 6364136223846793005n + 1442695040888963407n);
    sum = asIntN(64, sum + x + bigIntOf(i));
}
print("64-bit", [x, sum]);

// Replacements run instead, and the restored builtins run again.
const originalBigInt = BigInt;
const originalAsIntN = BigInt.asIntN;
BigInt.asIntN = (bits, value) => "replaced " + bits;
const replacedAsIntN = asIntN(8, 1n);
BigInt.asIntN = originalAsIntN;
globalThis.BigInt = value => "replaced " + value;
const replacedBigInt = bigIntOf(1);
globalThis.BigInt = originalBigInt;
print("replaced", [replacedAsIntN, replacedBigInt, bigIntOf(1), asIntN(8, 255n)]);
print("construct", [attempt(() => new BigInt(1))]);
