function withReplacedProperty(object, key, descriptor, callback) {
    const original = Object.getOwnPropertyDescriptor(object, key);
    Object.defineProperty(object, key, { configurable: true, ...descriptor });
    try {
        return callback();
    } finally {
        Object.defineProperty(object, key, original);
    }
}

function callThenManyTimes() {
    const promise = Promise.resolve(1);
    for (let i = 0; i < 100; ++i) promise.then(() => {});
    runQueuedPromiseJobs();
}

describe("lookups of then() after many calls", () => {
    test("a replaced Promise[Symbol.species] getter is called", () => {
        callThenManyTimes();

        class Other extends Promise {}
        let calls = 0;
        const result = withReplacedProperty(
            Promise,
            Symbol.species,
            {
                get() {
                    ++calls;
                    return Other;
                },
            },
            () => Promise.resolve(1).then(() => {})
        );
        expect(calls).toBe(1);
        expect(result).toBeInstanceOf(Other);
        expect(Promise.resolve(1).then(() => {}).constructor).toBe(Promise);
    });

    test("a Promise[Symbol.species] that is undefined gives a Promise", () => {
        callThenManyTimes();

        const result = withReplacedProperty(Promise, Symbol.species, { value: undefined }, () =>
            Promise.resolve(1).then(() => {})
        );
        expect(Object.getPrototypeOf(result)).toBe(Promise.prototype);
    });

    test("the species of a subclass is the subclass", () => {
        callThenManyTimes();

        class Derived extends Promise {}
        for (let i = 0; i < 100; ++i) expect(Derived.resolve(1).then(() => {})).toBeInstanceOf(Derived);
    });

    test("an own constructor property of the promise is read", () => {
        callThenManyTimes();

        class Other extends Promise {}
        const promise = Promise.resolve(1);
        promise.constructor = Other;
        expect(promise.then(() => {})).toBeInstanceOf(Other);
    });

    test("a replaced Promise.prototype.constructor is read", () => {
        callThenManyTimes();

        class Other extends Promise {}
        let calls = 0;
        const result = withReplacedProperty(
            Promise.prototype,
            "constructor",
            {
                get() {
                    ++calls;
                    return Other;
                },
            },
            () => Promise.resolve(1).then(() => {})
        );
        expect(calls).toBe(1);
        expect(result).toBeInstanceOf(Other);
    });
});

describe("lookups of await after many awaits", () => {
    async function awaitManyTimes(promise) {
        for (let i = 0; i < 100; ++i) await promise;
    }

    test("a replaced Promise.prototype.constructor getter is called for a settled promise", () => {
        const promise = Promise.resolve(1);
        awaitManyTimes(promise);
        runQueuedPromiseJobs();

        let calls = 0;
        let result;
        withReplacedProperty(
            Promise.prototype,
            "constructor",
            {
                get() {
                    ++calls;
                    return Promise;
                },
            },
            () => {
                (async () => {
                    result = await promise;
                })();
                runQueuedPromiseJobs();
            }
        );
        expect(calls).toBe(1);
        expect(result).toBe(1);
    });

    test("an own constructor property of a settled promise is read", () => {
        const promise = Promise.resolve(1);
        awaitManyTimes(promise);
        runQueuedPromiseJobs();

        let calls = 0;
        Object.defineProperty(promise, "constructor", {
            get() {
                ++calls;
                return Promise;
            },
        });
        let result;
        (async () => {
            result = await promise;
        })();
        runQueuedPromiseJobs();
        expect(calls).toBe(1);
        expect(result).toBe(1);
    });
});

describe("lookups of the combinators after many calls", () => {
    const combinators = ["all", "allSettled", "any", "race"];

    function callCombinatorsManyTimes(promise) {
        for (let i = 0; i < 100; ++i) {
            for (const combinator of combinators) Promise[combinator]([promise, 1]);
        }
        runQueuedPromiseJobs();
    }

    test("a replaced Promise.resolve is called with each element", () => {
        const promise = Promise.resolve(1);
        callCombinatorsManyTimes(promise);

        const originalResolve = Promise.resolve;
        for (const combinator of combinators) {
            const calls = [];
            withReplacedProperty(
                Promise,
                "resolve",
                {
                    value: function (value) {
                        calls.push([this, value]);
                        return originalResolve.call(this, value);
                    },
                },
                () => {
                    Promise[combinator]([promise, 2]);
                }
            );
            expect(calls).toEqual([
                [Promise, promise],
                [Promise, 2],
            ]);
        }
        runQueuedPromiseJobs();
    });

    test("the resolve of a subclass is called with each element", () => {
        callCombinatorsManyTimes(Promise.resolve(1));

        const calls = [];
        class Subclass extends Promise {
            static resolve(value) {
                calls.push(value);
                return super.resolve(value);
            }
        }
        for (const combinator of combinators) {
            calls.length = 0;
            const result = Subclass[combinator]([1, 2]);
            expect(result).toBeInstanceOf(Subclass);
            expect(calls).toEqual([1, 2]);
        }
        runQueuedPromiseJobs();
    });

    test("a Promise.resolve that is not a function rejects the result", () => {
        callCombinatorsManyTimes(Promise.resolve(1));

        for (const combinator of combinators) {
            let reason;
            withReplacedProperty(Promise, "resolve", { value: 1 }, () => {
                Promise[combinator]([1]).catch(error => {
                    reason = error;
                });
            });
            runQueuedPromiseJobs();
            expect(reason).toBeInstanceOf(TypeError);
        }
    });
});
