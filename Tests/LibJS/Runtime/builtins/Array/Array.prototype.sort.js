describe("Array.prototype.sort", () => {
    test("default sort compares code units across string representations", () => {
        for (const length of [0, 3, 7, 8, 15, 31, 32, 63, 128, 1024]) {
            const prefix = "é".repeat(length);
            const ordered = ["", "\0", "\0\0", "a", "a\0", "é", "ÿ", "Ā", "\ud800", "𐀀", "\udfff", "\ue000"];
            const expected = ordered.map(suffix => prefix + suffix);
            const strings = expected.map((text, index) => (index % 2 ? ("😀" + text + "!").slice(2, -1) : text));
            expect(strings.reverse().sort()).toEqual(expected);
        }
    });

    test("default sort keeps equal string keys in their original order", () => {
        const name = "é".repeat(64) + "\ud800";
        const first = { toString: () => name };
        const last = { toString: () => ("!" + name).slice(1) };
        const sorted = [name + "\0", first, name, last, "a"].sort();
        expect(sorted[0]).toBe("a");
        expect(sorted[1]).toBe(first);
        expect(sorted[2]).toBe(name);
        expect(sorted[3]).toBe(last);
        expect(sorted[4]).toBe(name + "\0");
    });

    test("basic functionality", () => {
        expect(Array.prototype.sort).toHaveLength(1);

        var arr = ["c", "b", "d", "a"];
        expect(arr.sort()).toEqual(arr);
        expect(arr).toEqual(["a", "b", "c", "d"]);

        arr = ["aa", "a"];
        expect(arr.sort()).toEqual(arr);
        expect(arr).toEqual(["a", "aa"]);

        arr = [1, 0];
        expect(arr.sort()).toBe(arr); // should be exactly same object
        expect(arr).toEqual([0, 1]);

        // numbers are sorted as strings
        arr = [205, -123, 22, 200, 3, -20, -2, -1, 25, 2, 0, 1];
        expect(arr.sort()).toEqual([-1, -123, -2, -20, 0, 1, 2, 200, 205, 22, 25, 3]);

        // mix of data, including empty slots and undefined
        arr = ["2", Infinity, null, null, , undefined, 5, , undefined, null, 54, "5"];
        expect(arr.sort()).toEqual(["2", 5, "5", 54, Infinity, null, null, null, undefined, undefined, , ,]);
        expect(arr.length).toEqual(12);

        // undefined compare function
        arr = ["2", Infinity, null, null, , undefined, 5n, , undefined, null, 54, "5"];
        expect(arr.sort(undefined)).toEqual(["2", 5n, "5", 54, Infinity, null, null, null, undefined, undefined, , ,]);
        expect(arr.length).toEqual(12);

        // numeric data with compare function to sort numerically
        arr = [50, 500, 5, Infinity, -Infinity, 0, 10, -10, 1, -1, 5, 0, 15, Infinity];
        expect(arr.sort((a, b) => a - b)).toEqual([
            -Infinity,
            -10,
            -1,
            0,
            0,
            1,
            5,
            5,
            10,
            15,
            50,
            500,
            Infinity,
            Infinity,
        ]);
        expect(arr.length).toEqual(14);

        // numeric data with compare function to sort reverse numerically
        arr = [50, 500, 5, Infinity, -Infinity, 0, 10, -10, 1, -1, 5, 0, 15, Infinity];
        expect(arr.sort((a, b) => b - a)).toEqual([
            Infinity,
            Infinity,
            500,
            50,
            15,
            10,
            5,
            5,
            1,
            0,
            0,
            -1,
            -10,
            -Infinity,
        ]);

        // small/edge cases
        expect([].sort()).toEqual([]);
        expect([5].sort()).toEqual([5]);
        expect([5, 5].sort()).toEqual([5, 5]);
        expect([undefined].sort()).toEqual([undefined]);
        expect([undefined, undefined].sort()).toEqual([undefined, undefined]);
        expect([,].sort()).toEqual([,]);
        expect([, ,].sort()).toEqual([, ,]);
        expect([5, ,].sort()).toEqual([5, ,]);
        expect([, , 5].sort()).toEqual([5, , ,]);

        // sorting should be stable
        arr = [
            { sorted_key: 2, other_property: 1 },
            { sorted_key: 2, other_property: 2 },
            { sorted_key: 1, other_property: 3 },
        ];
        arr.sort((a, b) => a.sorted_key - b.sorted_key);
        expect(arr[1].other_property == 1);
        expect(arr[2].other_property == 2);
    });

    test("sorting a frozen singleton returns the array", () => {
        const array = Object.freeze([1]);
        expect(array.sort()).toBe(array);
        expect(() => array.sort(null)).toThrow(TypeError);
        expect(() => Object.freeze([1, 2]).sort()).toThrow(TypeError);
    });

    test("sorting a singleton array-like only reads its length", () => {
        const accesses = [];
        const object = new Proxy(
            { 0: 1, length: 1 },
            {
                get(target, property) {
                    accesses.push(property);
                    return target[property];
                },
                has(target, property) {
                    accesses.push(property);
                    return property in target;
                },
                set(target, property) {
                    accesses.push(property);
                    return false;
                },
            }
        );
        expect(Array.prototype.sort.call(object)).toBe(object);
        expect(accesses).toEqual(["length"]);
    });

    test("that it makes no unnecessary calls to compare function", () => {
        expectNoCallCompareFunction = function (a, b) {
            expect().fail();
        };

        expect([].sort(expectNoCallCompareFunction)).toEqual([]);
        expect([1].sort(expectNoCallCompareFunction)).toEqual([1]);
        expect([1, undefined].sort(expectNoCallCompareFunction)).toEqual([1, undefined]);
        expect([undefined, undefined].sort(expectNoCallCompareFunction)).toEqual([undefined, undefined]);
        expect([, , 1, ,].sort(expectNoCallCompareFunction)).toEqual([1, , , ,]);
        expect([undefined, , 1, , undefined, ,].sort(expectNoCallCompareFunction)).toEqual([
            1,
            undefined,
            undefined,
            ,
            ,
            ,
        ]);
    });

    test("that it works on non-arrays", () => {
        var obj = { length: 0 };
        expect(Array.prototype.sort.call(obj)).toBe(obj);
        expect(obj).toEqual({ length: 0 });

        obj = { 0: 1, length: 0 };
        expect(Array.prototype.sort.call(obj, undefined)).toBe(obj);
        expect(obj).toEqual({ 0: 1, length: 0 });

        obj = { 0: 3, 1: 2, 2: 1, 3: 0, length: 2 };
        expect(Array.prototype.sort.call(obj)).toBe(obj);
        expect(obj).toEqual({ 0: 2, 1: 3, 2: 1, 3: 0, length: 2 });

        obj = { 0: 3, 1: 2, 2: 1, a: "b", hello: "friends!", length: 2 };
        expect(Array.prototype.sort.call(obj)).toBe(obj);
        expect(obj).toEqual({ 0: 2, 1: 3, 2: 1, a: "b", hello: "friends!", length: 2 });

        obj = { 0: 2, 1: 3, 2: 1, a: "b", hello: "friends!", length: 2 };
        expect(
            Array.prototype.sort.call(obj, (a, b) => {
                expect(a == 2 || a == 3).toBeTrue();
                expect(b == 2 || b == 3).toBeTrue();
                return b - a;
            })
        ).toBe(obj);
        expect(obj).toEqual({ 0: 3, 1: 2, 2: 1, a: "b", hello: "friends!", length: 2 });
    });

    test("that it handles abrupt completions correctly", () => {
        class TestError extends Error {
            constructor() {
                super();
                this.name = "TestError";
            }
        }

        arr = [1, 2, 3];
        expect(() =>
            arr.sort((a, b) => {
                throw new TestError();
            })
        ).toThrow(TestError);

        class DangerousToString {
            toString() {
                throw new TestError();
            }
        }
        arr = [new DangerousToString(), new DangerousToString()];
        expect(() => arr.sort()).toThrow(TestError);
    });

    test("that it does not use deleteProperty unnecessarily", () => {
        var obj = new Proxy(
            { 0: 5, 1: 4, 2: 3, length: 3 },
            {
                deleteProperty: function (target, property) {
                    expect().fail();
                },
            }
        );
        Array.prototype.sort.call(obj);
    });

    test("writeback observes a setter installed by the comparator", () => {
        const array = [3, 1, 2];
        const writes = [];
        let installed = false;
        array.sort((a, b) => {
            if (!installed) {
                installed = true;
                Object.defineProperty(array, 1, {
                    set(value) {
                        writes.push([array[0], value, array[2]]);
                    },
                });
            }
            return a - b;
        });
        expect(writes).toEqual([[1, 2, 2]]);
        expect(array[2]).toBe(3);
    });

    test("a comparator can freeze the original array or append to it", () => {
        const frozen = [2, 1];
        expect(() =>
            frozen.sort((a, b) => {
                Object.freeze(frozen);
                return a - b;
            })
        ).toThrow(TypeError);
        expect(frozen).toEqual([2, 1]);

        const longer = [2, 1];
        longer.sort((a, b) => {
            longer.push(0);
            return a - b;
        });
        expect(longer).toEqual([1, 2, 0]);
    });

    test("an ordered run needs one comparison per adjacent pair", () => {
        for (const array of [
            [1, 2, 2, 4, 5],
            [5, 4, 3, 2, 1],
        ]) {
            let comparisons = 0;
            const expected = array[0] === 1 ? [1, 2, 2, 4, 5] : [1, 2, 3, 4, 5];
            array.sort((a, b) => {
                ++comparisons;
                return a - b;
            });
            expect(array).toEqual(expected);
            expect(comparisons).toBe(array.length - 1);
        }
    });

    test("a descending prefix ends before equal elements", () => {
        const input = ["5a", "4a", "3a", "3b", "1a", "5b", "2a"];
        expect(input.toSorted((a, b) => a[0] - b[0])).toEqual(["1a", "2a", "3a", "3b", "4a", "5a", "5b"]);
    });

    test("an exception while finding the first run stops the sort before writeback", () => {
        const array = [4, 3, 2, 1];
        let calls = 0;
        expect(() =>
            array.sort((a, b) => {
                if (++calls === 2) throw new Error("stop");
                return a - b;
            })
        ).toThrowWithMessage(Error, "stop");
        expect(calls).toBe(2);
        expect(array).toEqual([4, 3, 2, 1]);
    });

    test("elements survive a collection after the comparator clears the array", () => {
        const array = [2, 1, 0, 1, 2, 0, 1].map((key, index) => ({ key, index }));
        array.sort((a, b) => {
            array.length = 0;
            gc();
            return a.key - b.key;
        });

        expect(array.map(item => item.index)).toEqual([2, 5, 1, 3, 6, 0, 4]);
    });

    test("inconsistent comparators sort the way websites expect", () => {
        const numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        const reversed = numbers.toReversed();

        expect([1, 2].sort(() => 1)).toEqual([1, 2]);
        expect([1, 2].sort(() => -1)).toEqual([2, 1]);
        expect(numbers.slice().sort(() => 1)).toEqual(numbers);
        expect(numbers.slice().sort(() => -1)).toEqual(reversed);
        expect(numbers.toSorted(() => 1)).toEqual(numbers);
        expect(numbers.toSorted(() => -1)).toEqual(reversed);

        // A comparator that returns a boolean never reports "less than".
        expect(reversed.slice().sort((a, b) => a > b)).toEqual(reversed);
        expect(numbers.slice().sort((a, b) => a < b)).toEqual(numbers);

        // A comparator that only looks at its first argument.
        expect([1, 2, 3, 4, 5].sort(a => (a === 3 ? -1 : 1))).toEqual([3, 1, 2, 4, 5]);
        expect([1, 2, 3, 4, 5].sort(a => (a === 3 ? 1 : -1))).toEqual([5, 4, 2, 1, 3]);
    });
});

test("sort and toSorted distinguish holes from undefined outside the allocated elements", () => {
    const array = [4, , undefined, 1];
    array.length = 10000;
    const sorted = array.toSorted((a, b) => a - b);
    expect(sorted.length).toBe(10000);
    expect(sorted[0]).toBe(1);
    expect(sorted[1]).toBe(4);
    expect(sorted[2]).toBeUndefined();
    expect(sorted.hasOwnProperty(9999)).toBeTrue();
    expect(sorted[9999]).toBeUndefined();

    array.sort((a, b) => a - b);
    expect(array.length).toBe(10000);
    expect(array[0]).toBe(1);
    expect(array[1]).toBe(4);
    expect(array[2]).toBeUndefined();
    expect(Object.keys(array)).toEqual(["0", "1", "2"]);
});

test("sort deletes the tail even when the comparator fills every hole", () => {
    const array = [3, , 1];
    array.sort((a, b) => {
        array.fill(42);
        return a - b;
    });
    expect(array.length).toBe(3);
    expect(array[0]).toBe(1);
    expect(array[1]).toBe(3);
    expect(2 in array).toBeFalse();
});

test("sort respects a comparator that prevents extensions on a holey array", () => {
    const array = [3, , 1];
    expect(() =>
        array.sort((a, b) => {
            Object.preventExtensions(array);
            return a - b;
        })
    ).toThrow(TypeError);
    expect(array[0]).toBe(1);
    expect(1 in array).toBeFalse();
    expect(array[2]).toBe(1);
});
