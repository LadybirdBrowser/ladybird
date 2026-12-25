test("basic functionality", () => {
    expect(Math.max).toHaveLength(2);

    expect(Math.max()).toBe(-Infinity);
    expect(Math.max(1)).toBe(1);
    expect(Math.max(2, 1)).toBe(2);
    expect(Math.max(1, 2, 3)).toBe(3);
    expect(Math.max(-0, 0)).toBe(0);
    expect(Math.max(0, -0)).toBe(0);
    expect(Math.max(NaN)).toBeNaN();
    expect(Math.max("String", 1)).toBeNaN();
});

test("coerces every argument in order, also after NaN", () => {
    const coerced = [];
    const number = value => ({
        valueOf() {
            coerced.push(value);
            return value;
        },
    });
    expect(Math.max(number(1), number(NaN), number(3), number(2))).toBeNaN();
    expect(coerced).toEqual([1, NaN, 3, 2]);

    const error = new Error("thrown by valueOf");
    const throwing = {
        valueOf() {
            throw error;
        },
    };
    expect(() => Math.max(NaN, throwing)).toThrow(error);
});
