test("length is 0", () => {
    expect(Array.prototype.flat).toHaveLength(0);
});

describe("error", () => {
    test("Issue #9317, stack overflow in flatten_into_array from flat call", () => {
        var a = [];
        a[0] = a;
        expect(() => {
            a.flat(3893232121);
        }).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
    });
});

describe("normal behavior", () => {
    test("basic functionality", () => {
        var array1 = [1, 2, [3, 4]];
        var array2 = [1, 2, [3, 4, [5, 6]]];
        var array3 = [1, 2, [3, 4, [5, 6]]];
        expect(array1.flat()).toEqual([1, 2, 3, 4]);
        expect(array2.flat()).toEqual([1, 2, 3, 4, [5, 6]]);
        expect(array3.flat(2)).toEqual([1, 2, 3, 4, 5, 6]);
    });

    test("calls depth as infinity", () => {
        var array1 = [1, 2, [3, 4, [5, 6, [7, 8]]]];
        expect(array1.flat(Infinity)).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
        expect(array1.flat(-Infinity)).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
    });

    test("calls depth as undefined", () => {
        var array1 = [1, 2, [3, 4, [5, 6, [7, 8]]]];
        expect(array1.flat(undefined)).toEqual([1, 2, 3, 4, [5, 6, [7, 8]]]);
    });

    test("calls depth as null", () => {
        var array1 = [1, 2, [3, 4, [5, 6, [7, 8]]]];
        expect(array1.flat(null)).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
        expect(array1.flat(NaN)).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
    });

    test("calls depth as non integer", () => {
        var array1 = [1, 2, [3, 4, [5, 6, [7, 8]]]];
        expect(array1.flat("depth")).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
        expect(array1.flat("2")).toEqual([1, 2, 3, 4, 5, 6, [7, 8]]);
        expect(array1.flat(2.1)).toEqual([1, 2, 3, 4, 5, 6, [7, 8]]);
        expect(array1.flat(0.7)).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
        expect(array1.flat([2])).toEqual([1, 2, 3, 4, 5, 6, [7, 8]]);
        expect(array1.flat([2, 1])).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
        expect(array1.flat({})).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
        expect(array1.flat({ depth: 2 })).toEqual([1, 2, [3, 4, [5, 6, [7, 8]]]]);
    });
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].flat).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            flat;
        }).toThrowWithMessage(ReferenceError, "'flat' is not defined");
    }
});

test("skips holes at each flattened level and keeps undefined", () => {
    const nested = [, 1, , undefined, 2];
    const array = [0, , nested, , 3];
    expect(array.flat(0)).toEqual([0, nested, 3]);
    const result = array.flat();
    expect(result).toEqual([0, 1, undefined, 2, 3]);
    expect(Object.hasOwn(result, 2)).toBeTrue();
    result[1] = 4;
    expect(nested[1]).toBe(1);
});

test("copies proxies without testing whether they are arrays at depth zero", () => {
    const { proxy, revoke } = Proxy.revocable([], {});
    revoke();
    expect([proxy].flat(0)[0]).toBe(proxy);
    expect([[proxy]].flat()[0]).toBe(proxy);
    expect(() => [proxy].flat()).toThrow(TypeError);
});

test("reads inherited elements of nested arrays and observes later changes", () => {
    const nested = [0, , 2];
    const array = [nested, 3];
    Object.setPrototypeOf(nested, {
        get 1() {
            delete nested[2];
            array[1] = 4;
            return 1;
        },
    });
    expect(array.flat()).toEqual([0, 1, 4]);
});

test("the species result can also be the nested array", () => {
    const nested = [1, 2];
    const array = ["a", nested];
    array.constructor = {
        [Symbol.species]: function () {
            return nested;
        },
    };
    expect(array.flat()).toBe(nested);
    expect(nested).toEqual(["a", "a", "a"]);
});
