function square(x) {
    return x ** 2;
}

function mathSquare(x) {
    return Math.pow(x, 2);
}

function warmUp(callback, values) {
    for (let i = 0; i < 20000; ++i) callback(values[i % values.length]);
}

const expected = [
    [0, 0],
    [-0, 0],
    [3, 9],
    [-3, 9],
    [0.1, 0.1 * 0.1],
    [-1.5, 2.25],
    [46341, 2147488281],
    [-2147483648, 4611686018427387904],
    [1e200, Infinity],
    [1e-200, 0],
    [Infinity, Infinity],
    [-Infinity, Infinity],
    [NaN, NaN],
    ["7", 49],
    [null, 0],
    [undefined, NaN],
];

function checkAll(callback) {
    for (const [value, result] of expected) expect(callback(value)).toBe(result);
}

test("squares of integers, and then of everything else", () => {
    warmUp(square, [1, 2, 3, -4]);
    checkAll(square);
    warmUp(mathSquare, [1, 2, 3, -4]);
    checkAll(mathSquare);
});

test("squares of doubles, and then of everything else", () => {
    const squareOfDouble = x => x ** 2;
    const mathSquareOfDouble = x => Math.pow(x, 2);
    warmUp(squareOfDouble, [0.5, 1.25, -3.75, 4]);
    checkAll(squareOfDouble);
    warmUp(mathSquareOfDouble, [0.5, 1.25, -3.75, 4]);
    checkAll(mathSquareOfDouble);
});

test("an object is converted once", () => {
    const squareOfObject = x => x ** 2;
    warmUp(squareOfObject, [1, 2.5]);
    let conversions = 0;
    const object = {
        valueOf() {
            ++conversions;
            return 5;
        },
    };
    expect(squareOfObject(object)).toBe(25);
    expect(conversions).toBe(1);
    warmUp(squareOfObject, [object]);
    expect(conversions).toBe(20001);
});

test("BigInts", () => {
    const squareOfBigInt = x => x ** 2n;
    warmUp(squareOfBigInt, [3n]);
    expect(squareOfBigInt(-12n)).toBe(144n);
    expect(() => square(3n)).toThrow(TypeError);
    expect(() => mathSquare(3n)).toThrow(TypeError);
});
