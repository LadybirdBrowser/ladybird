test("basic functionality", () => {
    expect(Array.prototype.at).toHaveLength(1);

    const array = ["a", "b", "c"];
    expect(array.at(0)).toBe("a");
    expect(array.at(1)).toBe("b");
    expect(array.at(2)).toBe("c");
    expect(array.at(3)).toBeUndefined();
    expect(array.at(Infinity)).toBeUndefined();
    expect(array.at(-1)).toBe("c");
    expect(array.at(-2)).toBe("b");
    expect(array.at(-3)).toBe("a");
    expect(array.at(-4)).toBeUndefined();
    expect(array.at(-Infinity)).toBeUndefined();
});

test("out-of-range index is not converted to an integer type", () => {
    const array = ["a", "b", "c"];
    expect(array.at(1e300)).toBeUndefined();
    expect(array.at(-1e300)).toBeUndefined();
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].at).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            at;
        }).toThrowWithMessage(ReferenceError, "'at' is not defined");
    }
});

test("reads data properties and accessors after index conversion", () => {
    const array = [1, 2];
    let reads = 0;
    Object.defineProperty(array, 0, {
        get() {
            ++reads;
            return this[1];
        },
    });
    expect(array.at(1)).toBe(2);
    expect(array.at(0)).toBe(2);
    expect(reads).toBe(1);
    expect(
        array.at({
            valueOf() {
                array.length = 1;
                Object.setPrototypeOf(array, { __proto__: Array.prototype, 1: "inherited" });
                return -1;
            },
        })
    ).toBe("inherited");
});

test("indices starting at 2^32 - 1 are named properties", () => {
    const object = { length: 2 ** 32 + 1, 0: "zero", 4294967295: "max", 4294967296: "next" };
    expect(Array.prototype.at.call(object, -2)).toBe("max");
    expect(Array.prototype.at.call(object, -1)).toBe("next");
});
