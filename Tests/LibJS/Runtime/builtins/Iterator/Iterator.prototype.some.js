describe("errors", () => {
    test("called with non-callable object", () => {
        expect(() => {
            Iterator.prototype.some(Symbol.hasInstance);
        }).toThrowWithMessage(TypeError, "predicate is not a function");
    });

    test("argument validation closes underlying iterator", () => {
        let closed = false;
        let iterator = {
            __proto__: Iterator.prototype,

            return() {
                closed = true;
                return {};
            },
        };

        expect(() => {
            iterator.some(Symbol.hasInstance);
        }).toThrowWithMessage(TypeError, "predicate is not a function");

        expect(closed).toBeTrue();
    });

    test("iterator's next method throws", () => {
        function TestError() {}

        class TestIterator extends Iterator {
            next() {
                throw new TestError();
            }
        }

        expect(() => {
            new TestIterator().some(() => 0);
        }).toThrow(TestError);
    });

    test("value returned by iterator's next method throws", () => {
        function TestError() {}

        class TestIterator extends Iterator {
            next() {
                return {
                    done: false,
                    get value() {
                        throw new TestError();
                    },
                };
            }
        }

        expect(() => {
            new TestIterator().some(() => 0);
        }).toThrow(TestError);
    });

    test("predicate function throws", () => {
        function TestError() {}

        class TestIterator extends Iterator {
            next() {
                return {
                    done: false,
                    value: 1,
                };
            }
        }

        expect(() => {
            new TestIterator().some(() => {
                throw new TestError();
            });
        }).toThrow(TestError);
    });
});

describe("normal behavior", () => {
    test("length is 1", () => {
        expect(Iterator.prototype.some).toHaveLength(1);
    });

    test("predicate function can see every value", () => {
        function* generator() {
            yield "a";
            yield "b";
        }

        let count = 0;

        const result = generator().some((value, index) => {
            ++count;

            switch (index) {
                case 0:
                    expect(value).toBe("a");
                    break;
                case 1:
                    expect(value).toBe("b");
                    break;
                default:
                    expect().fail(`Unexpected reducer invocation: value=${value} index=${index}`);
                    break;
            }

            return false;
        });

        expect(count).toBe(2);
        expect(result).toBeFalse();
    });

    test("iteration stops when predicate returns true", () => {
        function* generator() {
            yield "a";
            yield "b";
            yield "c";
        }

        let count = 0;

        const result = generator().some(value => {
            ++count;
            return value === "b";
        });

        expect(count).toBe(2);
        expect(result).toBeTrue();
    });
});

test("uses the captured next method and closes the receiver on an early return", () => {
    const calls = [];
    let index = 0;
    const iterator = {
        get [Symbol.iterator]() {
            throw new Error("unexpected @@iterator lookup");
        },
        get next() {
            calls.push("get next");
            return function () {
                calls.push("next");
                return { value: ++index, done: index > 2 };
            };
        },
        return() {
            calls.push("return");
            return {};
        },
    };

    expect(Iterator.prototype.some.call(iterator, value => value === 2)).toBeTrue();
    expect(calls).toEqual(["get next", "next", "next", "return"]);
});
