test("length is 1", () => {
    expect(Promise).toHaveLength(1);
});

describe("errors", () => {
    test("must be called as constructor", () => {
        expect(() => {
            Promise();
        }).toThrowWithMessage(TypeError, "Promise constructor must be called with 'new'");
    });

    test("executor must be a function", () => {
        expect(() => {
            new Promise();
        }).toThrowWithMessage(TypeError, "Promise executor must be a function");
    });
});

describe("normal behavior", () => {
    test("returns a Promise object", () => {
        const promise = new Promise(() => {});
        expect(promise).toBeInstanceOf(Promise);
        expect(typeof promise).toBe("object");
    });

    test("executor is called with resolve and reject functions", () => {
        let resolveFunction = null;
        let rejectFunction = null;
        new Promise((resolve, reject) => {
            resolveFunction = resolve;
            rejectFunction = reject;
        });
        expect(typeof resolveFunction).toBe("function");
        expect(typeof rejectFunction).toBe("function");
        expect(resolveFunction).not.toBe(rejectFunction);
        for (const fn of [resolveFunction, rejectFunction]) {
            expect(fn.name).toBe("");
            expect(fn).toHaveLength(1);
            expect(fn.toString()).toBe("function () { [native code] }");
        }
    });

    test("keeping only reject alive is enough to reject the promise", () => {
        let reject;
        let reason;
        new Promise((_, r) => (reject = r)).catch(error => {
            reason = error;
        });
        gc();
        reject(42);
        runQueuedPromiseJobs();
        expect(reason).toBe(42);
    });

    test("resolve and reject share the first call even while adopting a pending promise", () => {
        const inner = Promise.withResolvers();
        const outer = Promise.withResolvers();
        const log = [];
        outer.promise.then(
            value => log.push(value),
            reason => log.push(reason)
        );
        outer.resolve(inner.promise);
        outer.reject("ignored");
        runQueuedPromiseJobs();
        expect(log).toEqual([]);
        inner.resolve(42);
        runQueuedPromiseJobs();
        expect(log).toEqual([42]);
    });

    test("resolve takes effect before reading then", () => {
        const { promise, resolve, reject } = Promise.withResolvers();
        const log = [];
        const value = {
            get then() {
                reject("ignored");
                resolve("also ignored");
            },
        };
        promise.then(
            result => log.push(result === value),
            reason => log.push(reason)
        );
        resolve(value);
        runQueuedPromiseJobs();
        expect(log).toEqual([true]);
    });

    test("adoption enqueues a separate reaction for an already fulfilled promise", () => {
        const input = Promise.resolve(42);
        const outer = new Promise(resolve => resolve(input));
        const log = [];
        outer.then(value => log.push(value));
        Promise.resolve()
            .then(() => log.push("first"))
            .then(() => log.push("second"))
            .then(() => log.push("third"));
        runQueuedPromiseJobs();
        expect(log).toEqual(["first", "second", 42, "third"]);
    });

    test("adoption checks the species when the saved then is called", () => {
        const input = Promise.resolve(42);
        const outer = new Promise(resolve => resolve(input));
        const species = Object.getOwnPropertyDescriptor(Promise, Symbol.species);
        let reason;
        outer.catch(value => {
            reason = value;
        });
        try {
            Object.defineProperty(Promise, Symbol.species, {
                configurable: true,
                get() {
                    throw "changed";
                },
            });
            runQueuedPromiseJobs();
        } finally {
            Object.defineProperty(Promise, Symbol.species, species);
        }
        expect(reason).toBe("changed");
    });

    test("adoption resolves an object again when the reaction runs", () => {
        const value = {};
        const input = Promise.resolve(value);
        const outer = new Promise(resolve => resolve(input));
        let reason;
        outer.catch(error => {
            reason = error;
        });
        Object.defineProperty(value, "then", {
            get() {
                throw "changed";
            },
        });
        runQueuedPromiseJobs();
        expect(reason).toBe("changed");
    });
});
