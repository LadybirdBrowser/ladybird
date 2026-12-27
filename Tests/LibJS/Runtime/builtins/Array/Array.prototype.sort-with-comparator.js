// Sorts with a comparator run in JavaScript; these check what that must not change.

// Insertion sort, which is stable.
function sorted(array, less) {
    const result = [];
    for (const value of array) {
        let index = result.length;
        while (index > 0 && less(value, result[index - 1])) --index;
        result.splice(index, 0, value);
    }
    return result;
}

test("arrays of all small lengths sort stably", () => {
    let seed = 1;
    const random = limit => (seed = (seed * 48271) % 2147483647) % limit;
    for (let length = 0; length < 70; ++length) {
        for (const limit of [2, 10, 1000]) {
            const array = Array.from({ length }, (_, index) => ({ key: random(limit), index }));
            const expected = sorted(array, (a, b) => a.key < b.key).map(item => item.index);
            const compare = (a, b) => a.key - b.key;
            expect(array.toSorted(compare).map(item => item.index)).toEqual(expected);
            expect(array.sort(compare).map(item => item.index)).toEqual(expected);
        }
    }
});

test("typed arrays sort with a comparator", () => {
    const values = Array.from({ length: 100 }, (_, index) => (index * 37) % 101);
    const expected = sorted(values, (a, b) => a > b);
    const array = new Float64Array(values);
    expect([...array.toSorted((a, b) => b - a)]).toEqual(expected);
    expect([...array.sort((a, b) => b - a)]).toEqual(expected);

    const bigints = new BigInt64Array([3n, -1n, 2n, 5n]);
    expect([...bigints.toSorted((a, b) => (a < b ? 1 : -1))]).toEqual([5n, 3n, 2n, -1n]);
    expect([...bigints.toSorted()]).toEqual([-1n, 2n, 3n, 5n]);
});

test("runs followed by other elements", () => {
    const numeric = (a, b) => a - b;
    for (let run = 1; run < 20; ++run) {
        for (let rest = 0; rest < 5; ++rest) {
            const ascending = Array.from({ length: run }, (_, index) => index * 2);
            const others = Array.from({ length: rest }, (_, index) => (index * 7) % 5);
            for (const start of [ascending, ascending.toReversed()]) {
                const array = [...start, ...others];
                expect(array.toSorted(numeric)).toEqual(sorted(array, (a, b) => a < b));
            }
        }
    }
});

test("undefined goes last and never reaches the comparator", () => {
    const array = [3, undefined, 1, , undefined, 2];
    array.sort((a, b) => {
        expect(a).not.toBeUndefined();
        expect(b).not.toBeUndefined();
        return a - b;
    });
    expect(array).toEqual([1, 2, 3, undefined, undefined, ,]);
    expect(5 in array).toBeFalse();
    expect([undefined, 1].toSorted(() => expect().fail())).toEqual([1, undefined]);
});

test("results of the comparator convert with ToNumber", () => {
    expect([1, 2, 3].sort((a, b) => ({ valueOf: () => b - a }))).toEqual([3, 2, 1]);
    expect([1, 2, 3].sort((a, b) => `${b - a}`)).toEqual([3, 2, 1]);
    expect([2, 1].sort(() => NaN)).toEqual([2, 1]);
    expect([2, 1].sort(() => {})).toEqual([2, 1]);
    expect(() => [2, 1].sort(() => 1n)).toThrow(TypeError);
    expect(() => [2, 1].sort(() => Symbol())).toThrow(TypeError);
});

test("the comparator gets two arguments and an undefined this value", () => {
    "use strict";
    [2, 1].sort(function () {
        expect(this).toBeUndefined();
        expect(arguments).toHaveLength(2);
        return 0;
    });
});

test("accessors and iterators of the prototypes are not used", () => {
    const iterator = Array.prototype[Symbol.iterator];
    const fail = () => {
        throw new Error("observed");
    };
    let result;
    Object.defineProperty(Array.prototype, 0, { get: fail, set: fail, configurable: true });
    Array.prototype[Symbol.iterator] = fail;
    try {
        const array = [13, 1, 2, 5, 4, 12, 8, 7, 6, 9, 11, 10, 3];
        result = array.sort((a, b) => a - b);
    } finally {
        delete Array.prototype[0];
        Array.prototype[Symbol.iterator] = iterator;
    }
    expect(result).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]);
});

test("sorting without a comparator converts to strings", () => {
    expect([10, 9, 1, undefined, null, "a", true].sort()).toEqual([1, 10, 9, "a", null, true, undefined]);
    const items = ["b", "a", "b", "a"].map((key, index) => ({ index, toString: () => key }));
    expect(items.toSorted().map(item => item.index)).toEqual([1, 3, 0, 2]);
    expect(() => [Symbol(), 1].sort()).toThrow(TypeError);
    const symbol = Symbol();
    expect([undefined, symbol].sort()).toEqual([symbol, undefined]);
});
