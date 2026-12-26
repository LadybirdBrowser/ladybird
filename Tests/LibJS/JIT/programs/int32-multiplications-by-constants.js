// Int32 multiplications by constants, whose code depends on the constant: around the overflows, and at the zeros, which
// are -0 if one operand is negative.

const factors = [
    0,
    1,
    2,
    3,
    4,
    7,
    8,
    1000,
    65536,
    2 ** 30,
    2 ** 31 - 1,
    -1,
    -2,
    -3,
    -4,
    -1000,
    -65536,
    -(2 ** 30),
    -(2 ** 31),
];
const describe = number => (Object.is(number, -0) ? "-0" : String(number));

for (const factor of factors) {
    const multiply = new Function("x", `return x * ${factor};`);
    const multiplyInto = new Function("x", `x = x * ${factor}; return x;`);
    const multiplyBoth = new Function("x", `const y = x * ${factor}; return [x, y];`);

    const operands = new Set([1, 2, 3, 100]);
    const limit = factor === 0 ? 5 : Math.trunc(2 ** 31 / Math.abs(factor));
    for (const base of [0, limit, -limit, 2 ** 31 - 1, -(2 ** 31)])
        for (let offset = -2; offset <= 2; ++offset) operands.add((base + offset) | 0);

    for (const operand of operands) {
        // NB: Only products that are int32 (and not -0) before the operand, so that the code is for int32 products.
        const warm = factor < 0 ? -1 : 1;
        for (let i = 0; i < 300; ++i) {
            multiply(warm);
            multiplyInto(warm);
            multiplyBoth(warm);
        }
        const results = [multiply(operand), multiplyInto(operand), ...multiplyBoth(operand)];
        console.log(factor, describe(operand), ...results.map(describe));
    }
}
