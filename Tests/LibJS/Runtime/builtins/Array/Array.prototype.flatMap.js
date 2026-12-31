test("length is 1", () => {
    expect(Array.prototype.flatMap).toHaveLength(1);
});

describe("normal behavior", () => {
    test("basic functionality", () => {
        function identity(i) {
            return i;
        }

        var array1 = [1, 2, [3, 4]];
        var array2 = [1, 2, [3, 4, [5, 6]]];
        expect(array1.flatMap(identity)).toEqual([1, 2, 3, 4]);
        // only goes to depth 1
        expect(array2.flatMap(identity)).toEqual([1, 2, 3, 4, [5, 6]]);
    });

    test("flattens return values", () => {
        function double(i) {
            return [i, 2 * i];
        }

        var array1 = [1, 2];
        var array2 = [1, [3]];
        expect(array1.flatMap(double)).toEqual([1, 2, 2, 4]);

        // looks weird but it is correct
        expect(array2.flatMap(double)).toEqual([1, 2, [3], 6]);
    });

    test("callbacks sharing code use their own enclosing environment", () => {
        function add(offset) {
            return value => value + offset;
        }
        const addOne = add(1);
        const addTen = add(10);
        expect([1, 2].flatMap(addOne)).toEqual([2, 3]);
        expect([1, 2].flatMap(addTen)).toEqual([11, 12]);
        expect([1, 2].flatMap(addOne)).toEqual([2, 3]);
    });

    test("binds this value", () => {
        let this_ = undefined;
        function callable() {
            this_ = this;
        }
        const this_arg = { "yak?": "always" };
        [0].flatMap(callable, this_arg);
        expect(this_).toEqual(this_arg);
    });

    test("gives secondary arguments", () => {
        const found_values = [];
        const found_indices = [];
        const found_array_values = [];
        const found_this_values = [];
        function callable(val, index, obj) {
            found_values.push(val);
            found_indices.push(index);
            found_array_values.push(obj);
            found_this_values.push(this);
        }
        const this_arg = { "yak?": "always" };
        const array = ["a", "b", "c"];
        array.flatMap(callable, this_arg);

        expect(found_values).toEqual(["a", "b", "c"]);
        expect(found_indices).toEqual([0, 1, 2]);
        expect(found_array_values).toEqual([array, array, array]);
        expect(found_this_values).toEqual([this_arg, this_arg, this_arg]);
    });

    test("empty array means no calls", () => {
        let called = false;
        function callable() {
            called = true;
            throw "Should not be called";
        }
        [].flatMap(callable);
        expect(called).toBeFalse();
    });
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].flatMap).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            flatMap;
        }).toThrowWithMessage(ReferenceError, "'flatMap' is not defined");
    }
});

test("skips holes at both levels and flattens only one level", () => {
    const source = [1, , 3];
    const visits = [];
    const nested = [42];
    const result = source.flatMap((value, index) => {
        visits.push(index);
        return [, undefined, value, , nested];
    });
    expect(visits).toEqual([0, 2]);
    expect(result).toEqual([undefined, 1, [42], undefined, 3, [42]]);
    expect(result[2]).toBe(nested);
    expect(Object.hasOwn(result, 0)).toBeTrue();
});

test("uses IsArray even if Array.isArray is replaced", () => {
    const original = Array.isArray;
    const array = new Proxy([1, 2], {});
    const arrayLike = { 0: 3, length: 1, [Symbol.isConcatSpreadable]: true };
    let result;
    try {
        Array.isArray = () => {
            throw new Error("unexpected call");
        };
        result = [array, arrayLike].flatMap(value => value);
    } finally {
        Array.isArray = original;
    }
    expect(result).toEqual([1, 2, arrayLike]);

    const { proxy, revoke } = Proxy.revocable([], {});
    revoke();
    expect(() => [1].flatMap(() => proxy)).toThrow(TypeError);
});

test("reads and defines each mapped element before calling the mapper again", () => {
    const source = [0, 1, 2];
    const result = [];
    source.constructor = {
        [Symbol.species]: function () {
            return result;
        },
    };
    const seen = [];
    const copy = source.flatMap(value => {
        seen.push(result.length);
        const mapped = [value, 42];
        Object.defineProperty(mapped, 0, {
            get() {
                delete mapped[1];
                delete source[1];
                return value;
            },
        });
        return mapped;
    });
    expect(copy).toBe(result);
    expect(copy).toEqual([0, 2]);
    expect(seen).toEqual([0, 1]);
});
