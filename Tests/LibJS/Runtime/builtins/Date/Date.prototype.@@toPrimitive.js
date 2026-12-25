test("converts to the time value where a number is preferred", () => {
    const date = new Date(1234);
    // NB: The later conversions find the methods in the caches that the first one fills.
    for (let i = 0; i < 3; ++i) {
        expect(+date).toBe(1234);
        expect(new Date(5000) - date).toBe(3766);
        expect(typeof (date + 1)).toBe("string");
    }
    expect(+new Date(NaN)).toBeNaN();
});

test("follows replaced conversion methods", () => {
    const convert = date => +date;
    const date = new Date(1234);
    expect(convert(date)).toBe(1234);
    expect(convert(date)).toBe(1234);

    const withOwnValueOf = new Date(1234);
    withOwnValueOf.valueOf = () => 1;
    expect(convert(withOwnValueOf)).toBe(1);

    const { valueOf } = Date.prototype;
    Date.prototype.valueOf = () => 2;
    expect(convert(date)).toBe(2);
    Date.prototype.valueOf = valueOf;
    expect(convert(date)).toBe(1234);

    const toPrimitive = Object.getOwnPropertyDescriptor(Date.prototype, Symbol.toPrimitive);
    Object.defineProperty(Date.prototype, Symbol.toPrimitive, { ...toPrimitive, value: hint => hint });
    expect(convert(date)).toBeNaN();
    Object.defineProperty(Date.prototype, Symbol.toPrimitive, toPrimitive);
    expect(convert(date)).toBe(1234);
});
