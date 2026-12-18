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
