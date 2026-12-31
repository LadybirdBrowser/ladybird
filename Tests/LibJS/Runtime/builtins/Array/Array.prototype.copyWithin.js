test("length is 2", () => {
    expect(Array.prototype.copyWithin).toHaveLength(2);
});

describe("normal behavior", () => {
    test("Noop", () => {
        var array = [1, 2];
        array.copyWithin(0, 0);
        expect(array).toEqual([1, 2]);
    });

    test("basic behavior", () => {
        var array = [1, 2, 3];

        var b = array.copyWithin(1, 2);
        expect(b).toEqual(array);
        expect(array).toEqual([1, 3, 3]);

        b = array.copyWithin(2, 0);
        expect(b).toEqual(array);
        expect(array).toEqual([1, 3, 1]);
    });

    test("start > target", () => {
        var array = [1, 2, 3];
        var b = array.copyWithin(0, 1);
        expect(b).toEqual(array);
        expect(array).toEqual([2, 3, 3]);
    });

    test("overwriting behavior", () => {
        var array = [1, 2, 3];
        var b = array.copyWithin(1, 0);
        expect(b).toEqual(array);
        expect(array).toEqual([1, 1, 2]);
    });

    test("specify end", () => {
        var array = [1, 2, 3];

        b = array.copyWithin(2, 0, 1);
        expect(b).toEqual(array);
        expect(array).toEqual([1, 2, 1]);
    });
});

test("overlapping copies preserve holes and explicit undefined in both directions", () => {
    const array = [1, , undefined, 4, , 6];
    Object.defineProperty(array, "length", { writable: false });
    expect(array.copyWithin(1, 0, 5)).toBe(array);
    expect(array).toEqual([1, 1, , undefined, 4, ,]);
    expect(Object.keys(array)).toEqual(["0", "1", "3", "4"]);
    array.copyWithin(0, 1);
    expect(array).toEqual([1, , undefined, 4, , ,]);
    expect(Object.keys(array)).toEqual(["0", "2", "3"]);
});

test("converting the end can shrink the source or expose inherited elements", () => {
    const array = [1, 2, 3, 4];
    array.copyWithin(0, 1, {
        valueOf() {
            array.length = 2;
            return 4;
        },
    });
    expect(array).toHaveLength(2);
    expect(array[0]).toBe(2);
    expect(1 in array).toBeFalse();

    const other = [1, , 3];
    other.copyWithin(0, 1, {
        valueOf() {
            Object.setPrototypeOf(other, { 1: 42 });
            return 3;
        },
    });
    expect(other[0]).toBe(42);
    expect(other[1]).toBe(3);
});

test("a failed copy into a hole preserves earlier writes", () => {
    const array = Object.preventExtensions([1, , 3, 4]);
    expect(() => array.copyWithin(0, 2)).toThrow(TypeError);
    expect(array[0]).toBe(3);
    expect(1 in array).toBeFalse();
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].copyWithin).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            copyWithin;
        }).toThrowWithMessage(ReferenceError, "'copyWithin' is not defined");
    }
});
