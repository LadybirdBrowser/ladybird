function negate(value) {
    return -value;
}

test("negation", () => {
    expect(negate(1)).toBe(-1);
    expect(negate(-1.5)).toBe(1.5);
    expect(negate(-Infinity)).toBe(Infinity);
    expect(negate(NaN)).toBeNaN();
    expect(Object.is(negate(0), -0)).toBeTrue();
    expect(Object.is(negate(-0), 0)).toBeTrue();
});

test("negations that land on an int32 are the same Map keys as the int32", () => {
    const zero = new Map([[0, "zero"]]);
    zero.set(negate(-0), "negated -0");
    expect(zero.size).toBe(1);
    expect(zero.get(0)).toBe("negated -0");

    const minimum = new Map([[-2147483648, "minimum"]]);
    minimum.set(negate(2 ** 31), "negated 2^31");
    expect(minimum.size).toBe(1);
    expect(minimum.get(-2147483648)).toBe("negated 2^31");
});
