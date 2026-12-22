test("length is 1", () => {
    expect(Object.isSealed).toHaveLength(1);
});

describe("normal behavior", () => {
    test("returns true for non-object argument", () => {
        expect(Object.isSealed(42)).toBeTrue();
        expect(Object.isSealed("foobar")).toBeTrue();
    });

    test("returns false for regular object", () => {
        const o = { foo: "bar" };
        expect(Object.isSealed(o)).toBeFalse();
    });

    test("returns true for sealed object", () => {
        const o = { foo: "bar" };
        Object.seal(o);
        expect(Object.isSealed(o)).toBeTrue();
    });

    test("returns true for non-extensible empty object", () => {
        const o = {};
        Object.preventExtensions(o);
        expect(Object.isSealed(o)).toBeTrue();
    });
});

describe("objects of every kind", () => {
    test("non-extensible objects with configurable properties", () => {
        const object = Object.preventExtensions({ a: 1, b: 2 });
        expect(Object.isSealed(object)).toBeFalse();
        Object.defineProperty(object, "a", { configurable: false });
        expect(Object.isSealed(object)).toBeFalse();
        Object.defineProperty(object, "b", { configurable: false });
        expect(Object.isSealed(object)).toBeTrue();
        expect(Object.isFrozen(object)).toBeFalse();
    });

    test("arrays and symbol keys", () => {
        expect(Object.isSealed(Object.seal([1, 2]))).toBeTrue();
        expect(Object.isSealed(Object.preventExtensions([1, 2]))).toBeFalse();
        expect(Object.isSealed(Object.preventExtensions([]))).toBeTrue();
        const symbolKeyed = Object.preventExtensions({ [Symbol.iterator]: 1 });
        expect(Object.isSealed(symbolKeyed)).toBeFalse();
        expect(Object.isSealed(Object.seal(symbolKeyed))).toBeTrue();
    });
});
