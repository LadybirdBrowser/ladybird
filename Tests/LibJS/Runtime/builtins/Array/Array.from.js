test("length is 1", () => {
    expect(Array.from).toHaveLength(1);
});

describe("normal behavior", () => {
    test("empty array, no mapFn", () => {
        const a = Array.from([]);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("empty array, with mapFn, no thisArg", () => {
        const a = Array.from([], n => n);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("empty array, with mapFn, with thisArg", () => {
        const a = Array.from(
            [],
            function (n) {
                return n + this.value;
            },
            { value: 100 }
        );
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("empty string, no mapFn", () => {
        const a = Array.from("");
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("empty string, with mapFn, no thisArg", () => {
        const a = Array.from("", n => n);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("empty string, with mapFn, with thisArg", () => {
        const a = Array.from(
            "",
            function (n) {
                return n + this.value;
            },
            { value: 100 }
        );
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(0);
    });

    test("non-empty array, no mapFn", () => {
        const a = Array.from([5, 8, 1]);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(3);
        expect(a[0]).toBe(5);
        expect(a[1]).toBe(8);
        expect(a[2]).toBe(1);
    });

    test("non-empty array, with mapFn, no thisArg", () => {
        const a = Array.from([5, 8, 1], (n, i) => n - i);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(3);
        expect(a[0]).toBe(5);
        expect(a[1]).toBe(7);
        expect(a[2]).toBe(-1);
    });

    test("non-empty array, with mapFn, with thisArg", () => {
        const a = Array.from(
            [5, 8, 1],
            function (n, i) {
                return n - i + this.value;
            },
            { value: 100 }
        );
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(3);
        expect(a[0]).toBe(105);
        expect(a[1]).toBe(107);
        expect(a[2]).toBe(99);
    });

    test("non-empty string, no mapFn", () => {
        const a = Array.from("what");
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(4);
        expect(a[0]).toBe("w");
        expect(a[1]).toBe("h");
        expect(a[2]).toBe("a");
        expect(a[3]).toBe("t");
    });

    test("non-empty string, with mapFn, no thisArg", () => {
        const a = Array.from("what", (n, i) => n + n + i);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(4);
        expect(a[0]).toBe("ww0");
        expect(a[1]).toBe("hh1");
        expect(a[2]).toBe("aa2");
        expect(a[3]).toBe("tt3");
    });

    test("non-empty string, with mapFn, with thisArg", () => {
        const a = Array.from(
            "what",
            function (n, i) {
                return n + i + this.value;
            },
            { value: "a" }
        );
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(4);
        expect(a[0]).toBe("w0a");
        expect(a[1]).toBe("h1a");
        expect(a[2]).toBe("a2a");
        expect(a[3]).toBe("t3a");
    });

    test("shallow array copy, no mapFn", () => {
        const a = [1, 2, 3];
        const b = Array.from([a]);
        expect(b instanceof Array).toBeTrue();
        expect(b).toHaveLength(1);
        b[0][0] = 4;
        expect(a[0]).toBe(4);
    });

    test("shallow array copy, with mapFn, no thisArg", () => {
        const a = [1, 2, 3];
        const b = Array.from([a], n => n.map(n => n + 2));
        expect(b instanceof Array).toBeTrue();
        expect(b).toHaveLength(1);
        b[0][0] = 10;
        expect(a[0]).toBe(1);
        expect(b[0][0]).toBe(10);
        expect(b[0][1]).toBe(4);
        expect(b[0][2]).toBe(5);
    });

    test("shallow array copy, with mapFn, with thisArg", () => {
        const a = [1, 2, 3];
        const b = Array.from(
            [a],
            function (n, i) {
                return n.map(n => n + 2 + i + this.value);
            },
            { value: 100 }
        );
        expect(b instanceof Array).toBeTrue();
        expect(b).toHaveLength(1);
        b[0][0] = 10;
        expect(a[0]).toBe(1);
        expect(b[0][0]).toBe(10);
        expect(b[0][1]).toBe(104);
        expect(b[0][2]).toBe(105);
    });

    const rangeIterator = function (begin, end) {
        return {
            [Symbol.iterator]() {
                let value = begin - 1;
                return {
                    next() {
                        if (value < end) {
                            value += 1;
                        }
                        return { value: value, done: value >= end };
                    },
                };
            },
        };
    };

    test("from iterator, no mapFn", () => {
        const a = Array.from(rangeIterator(8, 10));
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(2);
        expect(a[0]).toBe(8);
        expect(a[1]).toBe(9);
    });

    test("from iterator, with mapFn, no thisArg", () => {
        const a = Array.from(rangeIterator(8, 10), n => --n);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(2);
        expect(a[0]).toBe(7);
        expect(a[1]).toBe(8);
    });

    test("from iterator, with mapFn, with thisArg", () => {
        const a = Array.from(
            rangeIterator(8, 10),
            function (n, i) {
                return n + i + this.value;
            },
            { value: 100 }
        );
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(2);
        expect(a[0]).toBe(108);
        expect(a[1]).toBe(110);
    });
});

describe("objects iterated by the array iterator", () => {
    // NB: The object is not copied, so that its getters run only when Array.from reads them.
    const iteratedLikeAnArray = object =>
        Object.defineProperty(object, Symbol.iterator, { value: Array.prototype.values });

    test("array-like objects", () => {
        const a = Array.from(iteratedLikeAnArray({ length: 3, 0: "a", 2: "c" }));
        expect(Array.isArray(a)).toBeTrue();
        expect(a).toEqual(["a", undefined, "c"]);
        expect(Object.keys(a)).toEqual(["0", "1", "2"]);
        a.push("d");
        expect(a).toHaveLength(4);
    });

    test("arguments objects and arrays with holes", () => {
        expect(
            (function () {
                return Array.from(arguments);
            })(1, 2, 3)
        ).toEqual([1, 2, 3]);

        const holey = Array.from([1, , 3]);
        expect(holey).toEqual([1, undefined, 3]);
        expect(1 in holey).toBeTrue();

        Array.prototype[1] = "inherited";
        try {
            expect(Array.from([1, , 3])).toEqual([1, "inherited", 3]);
        } finally {
            delete Array.prototype[1];
        }
    });

    test("the length is read before each element", () => {
        const log = [];
        const source = new Proxy([1, 2], {
            get(target, key, receiver) {
                log.push(key);
                return Reflect.get(target, key, receiver);
            },
        });
        expect(Array.from(source)).toEqual([1, 2]);
        expect(log).toEqual([Symbol.iterator, "length", "0", "length", "1", "length"]);
    });

    test("a length that changes", () => {
        let reads = 0;
        const source = iteratedLikeAnArray({
            get length() {
                return ++reads <= 3 ? reads : 0;
            },
            0: "x",
            1: "y",
            2: "z",
        });
        expect(Array.from(source)).toEqual(["x", "y", "z"]);
        expect(reads).toBe(4);
    });

    test("errors from the length and from elements", () => {
        expect(() =>
            Array.from(
                iteratedLikeAnArray({
                    get length() {
                        throw new RangeError();
                    },
                })
            )
        ).toThrow(RangeError);
        expect(() =>
            Array.from(
                iteratedLikeAnArray({
                    length: 2,
                    0: 1,
                    get 1() {
                        throw new EvalError();
                    },
                })
            )
        ).toThrow(EvalError);
    });

    test("typed arrays", () => {
        const typedArray = new Uint8Array([4, 5]);
        Object.defineProperty(typedArray, Symbol.iterator, { value: Array.prototype.values });
        expect(Array.from(typedArray)).toEqual([4, 5]);
    });

    test("other constructors and mapping functions", () => {
        class Subclass extends Array {}
        const source = iteratedLikeAnArray({ length: 2, 0: 1, 1: 2 });
        const instance = Subclass.from(source);
        expect(instance instanceof Subclass).toBeTrue();
        expect(Array.from(instance)).toEqual([1, 2]);
        expect(Array.from(source, value => value * 2)).toEqual([2, 4]);
    });

    test("typed arrays with their own iterator method", () => {
        const typedArray = new Float32Array([1.5, -0, NaN]);
        expect(Array.from(typedArray)).toEqual([1.5, -0, NaN]);
        expect(Array.from(typedArray, (value, index) => [value, index])).toEqual([
            [1.5, 0],
            [-0, 1],
            [NaN, 2],
        ]);

        const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
        const tracking = new Uint8Array(buffer);
        const grown = Array.from(tracking, (value, index) => {
            if (index === 0) buffer.resize(6);
            return index;
        });
        expect(grown).toEqual([0, 1, 2, 3, 4, 5]);

        const fixed = new Uint8Array(buffer, 0, 6);
        expect(() => Array.from(fixed, () => buffer.resize(2))).toThrow(TypeError);
        expect(() => Array.from(fixed, value => value)).toThrow(TypeError);
    });

    test("mapping functions that change the source", () => {
        const array = [1, 2, 3];
        const mapped = Array.from(array, (value, index) => {
            if (index === 0) array.push(4);
            if (index === 1) delete array[2];
            return value;
        });
        expect(mapped).toEqual([1, 2, undefined, 4]);
    });

    test("mapping functions that throw close the iterator", () => {
        const prototype = Object.getPrototypeOf([].values());
        const source = [1, 2, 3, 4];
        const throwAtSecond = value => {
            if (value === 2) throw new RangeError();
            return value;
        };
        expect(() => Array.from(source, throwAtSecond)).toThrow(RangeError);

        let closed = [];
        prototype.return = function () {
            closed.push(this.next().value);
            return {};
        };
        try {
            expect(() => Array.from(source, throwAtSecond)).toThrow(RangeError);
            expect(() => Array.from(new Uint8Array(source), throwAtSecond)).toThrow(RangeError);
            expect(Array.from(source, value => value)).toEqual(source);
        } finally {
            delete prototype.return;
        }
        expect(closed).toEqual([3, 3]);
    });

    test("errors that the mapping function did not throw leave the iterator open", () => {
        const prototype = Object.getPrototypeOf([].values());
        let closed = 0;
        prototype.return = function () {
            ++closed;
            return {};
        };
        try {
            const source = iteratedLikeAnArray({
                length: 2,
                0: 1,
                get 1() {
                    throw new EvalError();
                },
            });
            expect(() => Array.from(source, value => value)).toThrow(EvalError);

            // The iterator throws at the step after the last element.
            const typedArray = new Uint8Array(new ArrayBuffer(2, { maxByteLength: 2 }), 0, 2);
            const calls = [];
            expect(() =>
                Array.from(typedArray, (value, index) => {
                    calls.push(index);
                    if (index === 1) typedArray.buffer.resize(0);
                })
            ).toThrow(TypeError);
            expect(calls).toEqual([0, 1]);
        } finally {
            delete prototype.return;
        }
        expect(closed).toBe(0);
    });

    test("mapping functions that shrink a typed array", () => {
        const buffer = new ArrayBuffer(4, { maxByteLength: 4 });
        const mapped = Array.from(new Uint8Array(buffer), (value, index) => {
            if (index === 1) buffer.resize(3);
            return index;
        });
        expect(mapped).toEqual([0, 1, 2]);
    });

    test("a next method that is replaced", () => {
        const prototype = Object.getPrototypeOf([].values());
        const next = prototype.next;
        let calls = 0;
        prototype.next = function () {
            ++calls;
            return next.call(this);
        };
        try {
            expect(Array.from(iteratedLikeAnArray({ length: 2, 0: 1, 1: 2 }))).toEqual([1, 2]);
        } finally {
            prototype.next = next;
        }
        expect(calls).toBe(3);
        expect(Array.from(iteratedLikeAnArray({ length: 2, 0: 1, 1: 2 }))).toEqual([1, 2]);
    });
});
