test("basic functionality", () => {
    let o1 = new Object();
    let o2 = {};

    expect(Object.getPrototypeOf(o1)).toBe(Object.getPrototypeOf(o2));
    expect(Object.getPrototypeOf(Object.getPrototypeOf(o1))).toBeNull();

    Object.setPrototypeOf(o1, o2);
    expect(Object.getPrototypeOf(o1)).toBe(o2);
});

test("primitives get the prototype of the corresponding wrapper", () => {
    const getter = Object.getOwnPropertyDescriptor(Object.prototype, "__proto__").get;
    for (const [value, prototype] of [
        [123, Number.prototype],
        [false, Boolean.prototype],
        ["", String.prototype],
        [Symbol("s"), Symbol.prototype],
        [123n, BigInt.prototype],
    ]) {
        expect(Object.getPrototypeOf(value)).toBe(prototype);
        expect(getter.call(value)).toBe(prototype);
        expect(() => Reflect.getPrototypeOf(value)).toThrow(TypeError);
    }
    for (const value of [null, undefined]) {
        expect(() => Object.getPrototypeOf(value)).toThrow(TypeError);
        expect(() => getter.call(value)).toThrow(TypeError);
    }
});
