test("length is 0", () => {
    expect(Array.prototype.slice).toHaveLength(2);
});

test("basic functionality", () => {
    var array = ["hello", "friends", "serenity", 1];

    var slice = array.slice();
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["hello", "friends", "serenity", 1]);

    slice = array.slice(1);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["friends", "serenity", 1]);

    slice = array.slice(0, 2);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["hello", "friends"]);

    slice = array.slice(-1);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual([1]);

    slice = array.slice(1, 1);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual([]);

    slice = array.slice(1, -1);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["friends", "serenity"]);

    slice = array.slice(2, -1);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["serenity"]);

    slice = array.slice(0, 100);
    expect(array).toEqual(["hello", "friends", "serenity", 1]);
    expect(slice).toEqual(["hello", "friends", "serenity", 1]);
});

test("Invalid lengths", () => {
    var length = Math.pow(2, 32);

    var obj = {
        length: length,
    };

    expect(() => {
        Array.prototype.slice.call(obj, 0);
    }).toThrowWithMessage(RangeError, "Invalid array length");
});

test("uses ArraySpeciesCreate", () => {
    class ResultArray extends Array {}
    class DerivedArray extends Array {
        static get [Symbol.species]() {
            return ResultArray;
        }
    }

    var array = new DerivedArray(1, 2, 3);
    var slice = array.slice(1);
    expect(slice).toBeInstanceOf(ResultArray);
    expect(slice).toEqual([2, 3]);
});

describe("species result that already has elements", () => {
    test("longer packed result is truncated", () => {
        var array = [1, 2, 3, 4, 5];
        array.constructor = {
            [Symbol.species]: function () {
                return [9, 9, 9, 9, 9, 9];
            },
        };
        var slice = array.slice(0, 2);
        expect(slice).toEqual([1, 2]);
        expect(slice).toHaveLength(2);
    });

    test("bounds prefilled species results across optimized and generic paths", () => {
        const sliced = extensible => {
            const source = ["allowed"];
            const result = ["sentinel", "protected-tail"];
            if (!extensible) Object.preventExtensions(result);
            source.constructor = {
                [Symbol.species]: function () {
                    return result;
                },
            };
            return source.slice(0, 1);
        };

        expect(sliced(true)).toEqual(["allowed"]);
        expect(sliced(false)).toEqual(["allowed"]);
    });

    test("longer holey result is truncated", () => {
        var array = [1, 2, 3];
        array.constructor = {
            [Symbol.species]: function () {
                return [9, , 9, 9];
            },
        };
        var slice = array.slice(2);
        expect(slice).toEqual([3]);
    });

    test("empty slice truncates the result to zero", () => {
        var array = [1, 2, 3];
        array.constructor = {
            [Symbol.species]: function () {
                return [9, 9];
            },
        };
        expect(array.slice(2, 1)).toHaveLength(0);
    });

    test("result that is this", () => {
        var array = [1, 2, 3, 4, 5];
        array.constructor = {
            [Symbol.species]: function () {
                return array;
            },
        };
        var slice = array.slice(1, 3);
        expect(slice).toBe(array);
        expect(array).toEqual([2, 3]);
    });
});

describe("array resized before elements are copied", () => {
    test("shrunk while converting arguments", () => {
        var array = [1, 2, 3];
        var start = {
            valueOf() {
                array.length = 1;
                return 0;
            },
        };
        var slice = array.slice(start, 3);
        expect(slice).toHaveLength(3);
        expect(slice[0]).toBe(1);
        expect(1 in slice).toBeFalse();
        expect(2 in slice).toBeFalse();
    });

    test("shrunk by the species constructor", () => {
        var array = [1, 2, 3];
        array.constructor = {
            [Symbol.species]: function () {
                array.length = 1;
                return [];
            },
        };
        var slice = array.slice(0, 3);
        expect(slice).toHaveLength(3);
        expect(slice[0]).toBe(1);
        expect(1 in slice).toBeFalse();
        expect(2 in slice).toBeFalse();
    });
});

describe("species", () => {
    test("arrays with the intrinsic constructor and species", () => {
        const array = [1, 2, 3, 4];
        const result = array.slice(1, 3);
        expect(result).toEqual([2, 3]);
        expect(Object.getPrototypeOf(result)).toBe(Array.prototype);
        expect(array.slice(2, 1)).toEqual([]);
        expect(array.slice()).not.toBe(array);
    });

    test("a redefined species getter is called", () => {
        const descriptor = Object.getOwnPropertyDescriptor(Array, Symbol.species);
        let calls = 0;
        class Other extends Array {}
        Object.defineProperty(Array, Symbol.species, {
            get() {
                ++calls;
                return Other;
            },
            configurable: true,
        });
        try {
            const result = [1, 2, 3].slice(1);
            expect(calls).toBe(1);
            expect(result instanceof Other).toBeTrue();
            expect(Array.from(result)).toEqual([2, 3]);
        } finally {
            Object.defineProperty(Array, Symbol.species, descriptor);
        }
        expect(Object.getPrototypeOf([1].slice())).toBe(Array.prototype);
    });

    test("a species constructor that returns a longer array", () => {
        const source = [1, 2, 3, 4];
        const destination = [5, 6, 7, 8, 9];
        source.constructor = {
            [Symbol.species]: function () {
                return destination;
            },
        };
        expect(source.slice(1, 3)).toBe(destination);
        expect(destination).toEqual([2, 3]);
        expect(source.slice(4, 1)).toBe(destination);
        expect(destination).toEqual([]);
    });

    test("holes leave existing species properties alone", () => {
        const source = [1, , 3];
        const destination = [4, 5, 6, 7];
        source.constructor = {
            [Symbol.species]: function () {
                return destination;
            },
        };
        expect(source.slice()).toBe(destination);
        expect(destination).toEqual([1, 5, 3]);
    });

    test("a slice can end or start past the allocated elements", () => {
        const array = [1, , 3];
        array.length = 10000;
        const result = array.slice(1);
        expect(result).toHaveLength(9999);
        expect(Object.keys(result)).toEqual(["1"]);
        expect(result[1]).toBe(3);
        expect(array.slice(5000)).toHaveLength(5000);
    });

    test("a species constructor that returns the array itself", () => {
        const array = [1, 2, 3, 4];
        array.constructor = {
            [Symbol.species]: function () {
                return array;
            },
        };
        const result = array.slice(1, 3);
        expect(result).toBe(array);
        expect(Array.from(result)).toEqual([2, 3]);
    });
});

test("an inherited has trap can install a property on the receiver before the read", () => {
    const calls = [];
    const prototype = new Proxy(
        {},
        {
            has(target, key) {
                calls.push("has " + key);
                if (key === "1") {
                    array[1] = undefined;
                    return true;
                }
                return false;
            },
            get(target, key) {
                calls.push("get " + key);
                return 42;
            },
        }
    );
    const array = Object.assign(Object.create(prototype), { length: 3, 0: 7 });
    const result = Array.prototype.slice.call(array);
    expect(result.length).toBe(3);
    expect(result[0]).toBe(7);
    expect(Object.hasOwn(result, 1)).toBeTrue();
    expect(result[1]).toBeUndefined();
    expect(Object.hasOwn(result, 2)).toBeFalse();
    expect(calls).toEqual(["has 1", "has 2"]);
});

test("inherited indexed getters can change later elements", () => {
    const prototype = [];
    Object.defineProperty(prototype, 0, {
        get() {
            expect(this).toBe(array);
            delete this[1];
            this[2] = 17;
            return 9;
        },
    });
    const array = [, 8, ,];
    Object.setPrototypeOf(array, prototype);
    const result = array.slice();
    expect(result.length).toBe(3);
    expect(result[0]).toBe(9);
    expect(Object.hasOwn(result, 1)).toBeFalse();
    expect(result[2]).toBe(17);
});
