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

test("own property tests on primitive receivers follow ToObject", () => {
    for (const primitive of [17, false, 1n, Symbol(), "", "a😀"]) {
        const wrapper = Object(primitive);
        for (const key of [0, -0, 1, "2", "3", "01", "-0", "length", Symbol(), 0n]) {
            expect(Object.hasOwn(primitive, key)).toBe(Object.hasOwn(wrapper, key));
            expect(primitive.hasOwnProperty(key)).toBe(wrapper.hasOwnProperty(key));
            expect(primitive.propertyIsEnumerable(key)).toBe(wrapper.propertyIsEnumerable(key));
        }
    }
});

test("own property tests preserve receiver and key coercion order", () => {
    let calls = 0;
    const key = {
        [Symbol.toPrimitive]() {
            ++calls;
            return "length";
        },
    };
    expect(() => Object.hasOwn(null, key)).toThrow(TypeError);
    expect(calls).toBe(0);
    expect(() => Object.prototype.hasOwnProperty.call(undefined, key)).toThrow(TypeError);
    expect(calls).toBe(1);
    expect(Object.hasOwn("", key)).toBeTrue();
    expect((0).hasOwnProperty(key)).toBeFalse();
    expect("".propertyIsEnumerable(key)).toBeFalse();
    expect(calls).toBe(4);
});
