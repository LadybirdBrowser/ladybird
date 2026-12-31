test("length is 1", () => {
    expect(Array.prototype.fill).toHaveLength(1);
});

test("basic functionality", () => {
    var array = [1, 2, 3, 4];

    expect(array.fill(0, 2, 4)).toEqual([1, 2, 0, 0]);
    expect(array.fill(5, 1)).toEqual([1, 5, 5, 5]);
    expect(array.fill(6)).toEqual([6, 6, 6, 6]);

    expect([1, 2, 3].fill(4)).toEqual([4, 4, 4]);
    expect([1, 2, 3].fill(4, 1)).toEqual([1, 4, 4]);
    expect([1, 2, 3].fill(4, 1, 2)).toEqual([1, 4, 3]);
    expect([1, 2, 3].fill(4, 3, 3)).toEqual([1, 2, 3]);
    expect([1, 2, 3].fill(4, -3, -2)).toEqual([4, 2, 3]);
    expect([1, 2, 3].fill(4, NaN, NaN)).toEqual([1, 2, 3]);
    expect([1, 2, 3].fill(4, 3, 5)).toEqual([1, 2, 3]);
    expect(Array(3).fill(4)).toEqual([4, 4, 4]);
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].fill).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            fill;
        }).toThrowWithMessage(ReferenceError, "'fill' is not defined");
    }
});

test("filling the entire array leaves unused storage empty and handles changes during coercion", () => {
    const array = Array(25);
    const marker = {};
    expect(array.fill(marker)).toBe(array);
    expect(Object.keys(array)).toHaveLength(25);
    expect(array[24]).toBe(marker);
    array.length = 28;
    expect(25 in array).toBeFalse();
    expect(27 in array).toBeFalse();

    array.fill(42, {
        valueOf() {
            array.length = 2;
            return 0;
        },
    });
    expect(array).toEqual(Array(28).fill(42));
});

test("growing the array while converting the start leaves the new indices empty", () => {
    const array = [1, 2, 3];
    array.fill(42, {
        valueOf() {
            array.length = 5;
            return 0;
        },
    });

    expect(array).toHaveLength(5);
    expect(array.slice(0, 3)).toEqual([42, 42, 42]);
    expect(3 in array).toBeFalse();
    expect(4 in array).toBeFalse();
});

test("a partial fill only creates properties in the requested range", () => {
    const array = [, 1, , 3, , 5];
    Object.defineProperty(array, "length", { writable: false });
    const value = {};
    expect(array.fill(value, 1, -2)).toBe(array);
    expect(Object.keys(array)).toEqual(["1", "2", "3", "5"]);
    expect(array[1]).toBe(value);
    expect(array[2]).toBe(value);
    expect(array[3]).toBe(value);
    expect(array[5]).toBe(5);
});

test("coercing the end of a fill can install an indexed setter", () => {
    const array = [1, 2, 3];
    let stored;
    array.fill(42, 0, {
        valueOf() {
            Object.defineProperty(array, 1, {
                set(value) {
                    stored = value;
                },
            });
            return 3;
        },
    });
    expect(array[0]).toBe(42);
    expect(stored).toBe(42);
    expect(array[1]).toBeUndefined();
    expect(array[2]).toBe(42);
});

test("whole-array fills respect inherited setters and non-extensible arrays", () => {
    const array = [1, , 3];
    let stored;
    const prototype = Object.create(Array.prototype);
    Object.defineProperty(prototype, 1, {
        set(value) {
            stored = value;
        },
    });
    Object.setPrototypeOf(array, prototype);
    array.fill(5);
    expect(stored).toBe(5);
    expect(Object.hasOwn(array, 1)).toBeFalse();

    const fixed = Object.preventExtensions([1, , 3]);
    expect(() => fixed.fill(5)).toThrow(TypeError);
    expect(fixed[0]).toBe(5);
    expect(1 in fixed).toBeFalse();
    expect(fixed[2]).toBe(3);
});

test("filling an array can write existing properties or create them below a read-only length", () => {
    const packed = Object.preventExtensions([1, 2, 3]);
    expect(packed.fill(4)).toEqual([4, 4, 4]);

    const holey = Array(3);
    Object.defineProperty(holey, "length", { writable: false });
    expect(holey.fill(5)).toEqual([5, 5, 5]);
    expect(Object.getOwnPropertyDescriptor(holey, "length").writable).toBeFalse();
});
