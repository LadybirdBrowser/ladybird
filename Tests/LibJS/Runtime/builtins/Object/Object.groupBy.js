test("length is 2", () => {
    expect(Object.groupBy).toHaveLength(2);
});

describe("errors", () => {
    test("callback must be a function", () => {
        expect(() => {
            Object.groupBy([], undefined);
        }).toThrowWithMessage(TypeError, "undefined is not a function");
    });

    test("null or undefined items value", () => {
        expect(() => {
            Object.groupBy();
        }).toThrowWithMessage(TypeError, "undefined cannot be converted to an object");

        expect(() => {
            Object.groupBy(undefined);
        }).toThrowWithMessage(TypeError, "undefined cannot be converted to an object");

        expect(() => {
            Object.groupBy(null);
        }).toThrowWithMessage(TypeError, "null cannot be converted to an object");
    });
});

describe("normal behavior", () => {
    test("basic functionality", () => {
        const array = [1, 2, 3, 4, 5, 6];
        const visited = [];

        const firstResult = Object.groupBy(array, value => {
            visited.push(value);
            return value % 2 === 0;
        });

        expect(visited).toEqual([1, 2, 3, 4, 5, 6]);
        expect(firstResult.true).toEqual([2, 4, 6]);
        expect(firstResult.false).toEqual([1, 3, 5]);

        const firstKeys = Object.keys(firstResult);
        expect(firstKeys).toHaveLength(2);
        expect(firstKeys[0]).toBe("false");
        expect(firstKeys[1]).toBe("true");

        const secondResult = Object.groupBy(array, (_, index) => {
            return index < array.length / 2;
        });

        expect(secondResult.true).toEqual([1, 2, 3]);
        expect(secondResult.false).toEqual([4, 5, 6]);

        const secondKeys = Object.keys(secondResult);
        expect(secondKeys).toHaveLength(2);
        expect(secondKeys[0]).toBe("true");
        expect(secondKeys[1]).toBe("false");
    });

    test("never calls callback with empty array", () => {
        var callbackCalled = 0;
        expect(
            Object.groupBy([], () => {
                callbackCalled++;
            })
        ).toEqual({});
        expect(callbackCalled).toBe(0);
    });

    test("calls callback once for every item", () => {
        var callbackCalled = 0;
        const result = Object.groupBy([1, 2, 3], () => {
            callbackCalled++;
        });
        expect(result.undefined).toEqual([1, 2, 3]);
        expect(callbackCalled).toBe(3);
    });
});

test("creates ordinary data properties on a null-prototype object", () => {
    const symbol = Symbol();
    const result = Object.groupBy([symbol, 0, "0", "__proto__"], value => value);
    expect(Object.getPrototypeOf(result)).toBeNull();
    expect(Reflect.ownKeys(result)).toEqual(["0", "__proto__", symbol]);
    expect(result[symbol]).toEqual([symbol]);
    expect(result[0]).toEqual([0, "0"]);
    expect(Object.getOwnPropertyDescriptor(result, "__proto__")).toEqual({
        value: ["__proto__"],
        writable: true,
        enumerable: true,
        configurable: true,
    });
});

test("converts each key once, before reading the next element", () => {
    const input = [1, 2];
    let conversions = 0;
    const key = {
        [Symbol.toPrimitive](hint) {
            expect(hint).toBe("string");
            if (++conversions === 1) input.push(3);
            return "__proto__";
        },
    };
    const groups = Object.groupBy(input, () => key);
    expect(conversions).toBe(3);
    expect(groups.__proto__).toEqual([1, 2, 3]);
});

test("closes the iterator if converting a key throws", () => {
    const calls = [];
    function* items() {
        try {
            yield 1;
            yield 2;
        } finally {
            calls.push("closed");
        }
    }

    expect(() =>
        Object.groupBy(items(), () => ({
            toString() {
                calls.push("key");
                throw new RangeError();
            },
        }))
    ).toThrow(RangeError);
    expect(calls).toEqual(["key", "closed"]);
});

test("group elements ignore inherited setters", () => {
    let calls = 0;
    let groups;
    try {
        Object.defineProperty(Array.prototype, 1, {
            set() {
                ++calls;
            },
            configurable: true,
        });
        groups = Object.groupBy([1, 2, 3], () => "key");
    } finally {
        delete Array.prototype[1];
    }
    expect(calls).toBe(0);
    expect(groups.key).toEqual([1, 2, 3]);
});
