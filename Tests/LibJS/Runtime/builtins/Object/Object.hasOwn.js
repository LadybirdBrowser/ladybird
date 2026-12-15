describe("basic functionality", () => {
    test("length", () => {
        expect(Object.hasOwn).toHaveLength(2);
    });

    test("returns true for existent own property", () => {
        const o = { foo: "bar" };
        expect(Object.hasOwn(o, "foo")).toBeTrue();
    });

    test("returns false for non-existent own property", () => {
        const o = {};
        expect(Object.hasOwn(o, "foo")).toBeFalse();
    });

    test("returns false for existent prototype chain property", () => {
        const o = {};
        Object.prototype.foo = "bar";
        expect(Object.hasOwn(o, "foo")).toBeFalse();
    });
});

describe("errors", () => {
    test("null argument", () => {
        expect(() => {
            Object.hasOwn(null);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });

    test("undefined argument", () => {
        expect(() => {
            Object.hasOwn(undefined);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });
});

test("BigInt typed array indices follow the bounds of a resizable buffer", () => {
    const buffer = new ArrayBuffer(16, { maxByteLength: 24 });
    const view = new BigInt64Array(buffer, 8);
    Object.setPrototypeOf(view, { 0: 0, 1: 1 });
    expect(Object.hasOwn(view, 0)).toBeTrue();
    expect(Object.hasOwn(view, 1)).toBeFalse();
    buffer.resize(24);
    expect(Object.hasOwn(view, "1")).toBeTrue();
    buffer.resize(0);
    expect(Object.hasOwn(view, 0)).toBeFalse();
    buffer.resize(16);
    expect(Object.hasOwn(view, 0)).toBeTrue();
    buffer.transfer();
    expect(Object.hasOwn(view, 0)).toBeFalse();
});
