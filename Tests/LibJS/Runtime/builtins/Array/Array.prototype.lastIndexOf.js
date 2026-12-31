test("length is 1", () => {
    expect(Array.prototype.lastIndexOf).toHaveLength(1);
});

test("basic functionality", () => {
    var array = [1, 2, 3, 1, "hello"];

    expect(array.lastIndexOf("hello")).toBe(4);
    expect(array.lastIndexOf("hello", 1000)).toBe(4);
    expect(array.lastIndexOf(1)).toBe(3);
    expect(array.lastIndexOf(1, -1)).toBe(3);
    expect(array.lastIndexOf(1, -2)).toBe(3);
    expect(array.lastIndexOf(2)).toBe(1);
    expect(array.lastIndexOf(2, -3)).toBe(1);
    expect(array.lastIndexOf(2, -4)).toBe(1);
    expect([].lastIndexOf("hello")).toBe(-1);
    expect([].lastIndexOf("hello", 10)).toBe(-1);
    expect([].lastIndexOf("hello", -10)).toBe(-1);
    expect([].lastIndexOf()).toBe(-1);
    expect([undefined].lastIndexOf()).toBe(0);
    expect([undefined, undefined, undefined].lastIndexOf()).toBe(2);
});

test("out-of-range fromIndex is not converted to an integer type", () => {
    expect([1].lastIndexOf(1, -1e300)).toBe(-1);
});

test("searches backwards within and across vectors and the final partial vector", () => {
    const array = Array(21).fill(1);
    for (const index of [0, 3, 7, 8, 14, 17, 20]) array[index] = index % 2 ? -0 : 0;
    for (const [from, expected] of [
        [0, 0],
        [6, 3],
        [7, 7],
        [12, 8],
        [16, 14],
        [-2, 17],
        [Infinity, 20],
    ]) {
        expect(array.lastIndexOf(0, from)).toBe(expected);
        expect(array.lastIndexOf(-0, from)).toBe(expected);
    }
    array[20] = NaN;
    expect(array.lastIndexOf(NaN)).toBe(-1);
});

test("skips holes but finds stored undefined and inherited values", () => {
    const array = [undefined, , 2, undefined, , 5];
    array.length = 100;
    expect(array.lastIndexOf(undefined)).toBe(3);
    expect(array.lastIndexOf(undefined, 2)).toBe(0);
    expect(array.lastIndexOf(5, undefined)).toBe(-1);
    expect(
        array.lastIndexOf(5, {
            valueOf() {
                array.length = 2;
                Object.setPrototypeOf(array, { 80: 5 });
                return Infinity;
            },
        })
    ).toBe(80);
});

test("compares strings and BigInts by value", () => {
    const array = ["ab", 12345678901234567890n, "ab", 12345678901234567890n];
    expect(array.lastIndexOf(["a", "b"].join(""))).toBe(2);
    expect(array.lastIndexOf(BigInt("12345678901234567890"))).toBe(3);
});
