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
});
