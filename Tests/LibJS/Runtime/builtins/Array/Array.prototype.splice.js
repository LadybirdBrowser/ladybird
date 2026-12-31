test("length is 2", () => {
    expect(Array.prototype.splice).toHaveLength(2);
});

test("basic functionality", () => {
    var array = ["hello", "friends", "serenity", 1, 2];
    var removed = array.splice(3);
    expect(array).toEqual(["hello", "friends", "serenity"]);
    expect(removed).toEqual([1, 2]);

    array = ["hello", "friends", "serenity", 1, 2];
    removed = array.splice(-2);
    expect(array).toEqual(["hello", "friends", "serenity"]);
    expect(removed).toEqual([1, 2]);

    array = ["hello", "friends", "serenity", 1, 2];
    removed = array.splice(-2, 1);
    expect(array).toEqual(["hello", "friends", "serenity", 2]);
    expect(removed).toEqual([1]);

    array = ["serenity"];
    removed = array.splice(0, 0, "hello", "friends");
    expect(array).toEqual(["hello", "friends", "serenity"]);
    expect(removed).toEqual([]);

    array = ["goodbye", "friends", "serenity"];
    removed = array.splice(0, 1, "hello");
    expect(array).toEqual(["hello", "friends", "serenity"]);
    expect(removed).toEqual(["goodbye"]);

    array = ["foo", "bar", "baz"];
    removed = array.splice();
    expect(array).toEqual(["foo", "bar", "baz"]);
    expect(removed).toEqual([]);

    removed = array.splice(0, 123);
    expect(array).toEqual([]);
    expect(removed).toEqual(["foo", "bar", "baz"]);

    array = ["foo", "bar", "baz"];
    removed = array.splice(123, 123);
    expect(array).toEqual(["foo", "bar", "baz"]);
    expect(removed).toEqual([]);

    array = ["foo", "bar", "baz"];
    removed = array.splice(-123, 123);
    expect(array).toEqual([]);
    expect(removed).toEqual(["foo", "bar", "baz"]);

    array = ["foo", "bar"];
    removed = array.splice(1, 1, "baz");
    expect(array).toEqual(["foo", "baz"]);
    expect(removed).toEqual(["bar"]);
});

test("Invalid lengths", () => {
    var length = Math.pow(2, 32);

    var obj = {
        length: length,
    };

    expect(() => {
        Array.prototype.splice.call(obj, 0);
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
    var removed = array.splice(1, 1, 9);
    expect(removed).toBeInstanceOf(ResultArray);
    expect(removed).toEqual([2]);
    expect(array).toEqual([1, 9, 3]);
});

describe("species result that already has elements", () => {
    test("holes in the removed range leave existing properties alone", () => {
        const array = [0, , 2, , 4];
        const result = [5, 6, 7, 8];
        array.constructor = {
            [Symbol.species]: function () {
                return result;
            },
        };
        expect(array.splice(1, 3)).toBe(result);
        expect(result).toEqual([5, 2, 7]);
        expect([...array]).toEqual([0, 4]);
    });

    test("growing the receiver replaces only the indexed properties of the result", () => {
        const array = [1, 2, 3, 4, 5];
        const result = [, 6, 7];
        result.marker = 8;
        array.constructor = {
            [Symbol.species]: function () {
                array[2] = 9;
                return result;
            },
        };
        expect(array.splice(1, 2, 10, 11, 12)).toBe(result);
        expect([...result]).toEqual([2, 9]);
        expect(result.marker).toBe(8);
        expect([...array]).toEqual([1, 10, 11, 12, 4, 5]);
    });

    test("longer removed array is truncated", () => {
        var array = [1, 2, 3, 4, 5];
        array.constructor = {
            [Symbol.species]: function () {
                return [9, 9, 9, 9, 9, 9];
            },
        };
        var removed = array.splice(1, 2);
        expect(removed).toEqual([2, 3]);
        expect(array).toEqual([1, 4, 5]);
    });

    test("nothing removed truncates the result to zero", () => {
        var array = [1, 2];
        array.constructor = {
            [Symbol.species]: function () {
                return [9, 9];
            },
        };
        var removed = array.splice(1, 0, "x");
        expect(removed).toHaveLength(0);
        expect(array).toEqual([1, "x", 2]);
    });

    test("removed array that is this", () => {
        var array = [1, 2, 3, 4, 5];
        array.constructor = {
            [Symbol.species]: function () {
                return array;
            },
        };
        var removed = array.splice(1, 2);
        expect(removed).toBe(array);
        expect(array).toHaveLength(3);
        expect(array[0]).toBe(2);
        expect(1 in array).toBeFalse();
        expect(2 in array).toBeFalse();
    });
});

test("preserves holes in the removed range and the shifted tail", () => {
    const array = [0, 1, , 3, 4, , 6, undefined, 8];
    const removed = array.splice(1, 4, "a");
    expect(removed).toHaveLength(4);
    expect(Object.keys(removed)).toEqual(["0", "2", "3"]);
    expect([...removed]).toEqual([1, undefined, 3, 4]);
    expect(Object.keys(array)).toEqual(["0", "1", "3", "4", "5"]);
    expect([...array]).toEqual([0, "a", undefined, 6, undefined, 8]);

    array.splice(1, 0, "b", "c");
    expect(Object.keys(array)).toEqual(["0", "1", "2", "3", "5", "6", "7"]);
    expect([...array]).toEqual([0, "b", "c", "a", undefined, 6, undefined, 8]);
});

test("throws if the array length is not writable", () => {
    var array = [1, 2, 3];
    Object.defineProperty(array, "length", { writable: false });

    expect(() => {
        array.splice(1, 1);
    }).toThrow(TypeError);
    expect(array[0]).toBe(1);
    expect(array[1]).toBe(3);
    expect(array[2]).toBeUndefined();
    expect(2 in array).toBeFalse();
    expect(array.length).toBe(3);
});

describe("array resized before elements are moved", () => {
    test("shrunk while converting arguments", () => {
        var array = [1, 2, 3];
        var deleteCount = {
            valueOf() {
                array.length = 1;
                return 3;
            },
        };
        var removed = array.splice(0, deleteCount);
        expect(removed).toHaveLength(3);
        expect(removed[0]).toBe(1);
        expect(1 in removed).toBeFalse();
        expect(2 in removed).toBeFalse();
        expect(array).toHaveLength(0);
    });

    test("grown while converting arguments", () => {
        var array = [1, 2, 3];
        var deleteCount = {
            valueOf() {
                array.push(4);
                return 1;
            },
        };
        var removed = array.splice(0, deleteCount);
        expect(removed).toEqual([1]);
        expect(array).toEqual([2, 3]);
    });
});
