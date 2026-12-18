test("length is 1", () => {
    expect(Promise.resolve).toHaveLength(1);
});

describe("normal behavior", () => {
    test("returns a Promise", () => {
        const resolvedPromise = Promise.resolve();
        expect(resolvedPromise).toBeInstanceOf(Promise);
    });

    test("returned Promise is resolved with given argument", () => {
        let fulfillmentValue = null;
        Promise.resolve("Some value").then(value => {
            fulfillmentValue = value;
        });
        runQueuedPromiseJobs();
        expect(fulfillmentValue).toBe("Some value");
    });

    test("works with subclasses", () => {
        class CustomPromise extends Promise {}

        const resolvedPromise = CustomPromise.resolve("Some value");
        expect(resolvedPromise).toBeInstanceOf(CustomPromise);

        let fulfillmentValue = null;
        resolvedPromise.then(value => {
            fulfillmentValue = value;
        });
        runQueuedPromiseJobs();
        expect(fulfillmentValue).toBe("Some value");
    });

    test("then of a thenable is called in a job", () => {
        const log = [];
        const thenable = {
            then(resolve) {
                log.push("then");
                resolve(1);
            },
        };
        let result;
        Promise.resolve(thenable).then(value => {
            result = value;
        });
        log.push("after resolve");
        runQueuedPromiseJobs();
        expect(log).toEqual(["after resolve", "then"]);
        expect(result).toBe(1);
    });

    test("a throwing then getter rejects the promise", () => {
        const error = new Error("then");
        const thenable = {
            get then() {
                throw error;
            },
        };
        let reason;
        Promise.resolve(thenable).catch(value => {
            reason = value;
        });
        runQueuedPromiseJobs();
        expect(reason).toBe(error);
    });

    test("an object without then fulfills the promise", () => {
        const object = {};
        let result;
        Promise.resolve(object).then(value => {
            result = value;
        });
        runQueuedPromiseJobs();
        expect(result).toBe(object);
    });

    test("a promise of another constructor is adopted", () => {
        class Derived extends Promise {}
        const derived = Derived.resolve(1);
        const promise = Promise.resolve(derived);
        expect(promise).not.toBe(derived);
        expect(Object.getPrototypeOf(promise)).toBe(Promise.prototype);
        let result;
        promise.then(value => {
            result = value;
        });
        runQueuedPromiseJobs();
        expect(result).toBe(1);
    });
});

describe("errors", () => {
    test("this value must be an object", () => {
        expect(() => {
            Promise.resolve.call("foo");
        }).toThrowWithMessage(TypeError, "foo is not an object");
    });
});
