describe("await in an async generator", () => {
    test("resumes with the value of a primitive, a promise and a thenable", () => {
        let resolvePending;
        const pending = new Promise(resolve => {
            resolvePending = resolve;
        });
        const thenable = {
            then(onFulfilled) {
                onFulfilled("thenable");
            },
        };
        async function* generator() {
            const values = [];
            values.push(await 1);
            values.push(await Promise.resolve("fulfilled"));
            values.push(await pending);
            values.push(await thenable);
            yield values;
        }
        let result;
        generator()
            .next()
            .then(value => {
                result = value;
            });
        runQueuedPromiseJobs();
        expect(result).toBeUndefined();
        resolvePending("pending");
        runQueuedPromiseJobs();
        expect(result).toEqual({ value: [1, "fulfilled", "pending", "thenable"], done: false });
    });

    test("throws the reason of a rejected promise into the generator", () => {
        const error = new Error("rejected");
        let rejectPending;
        const pending = new Promise((_, reject) => {
            rejectPending = reject;
        });
        async function* generator() {
            const reasons = [];
            try {
                await Promise.reject(error);
            } catch (reason) {
                reasons.push(reason);
            }
            try {
                await pending;
            } catch (reason) {
                reasons.push(reason);
            }
            yield reasons;
        }
        let result;
        generator()
            .next()
            .then(value => {
                result = value;
            });
        runQueuedPromiseJobs();
        expect(result).toBeUndefined();
        rejectPending("pending");
        runQueuedPromiseJobs();
        expect(result.value).toEqual([error, "pending"]);
    });

    test("throws into the generator right away when the constructor getter of a promise throws", () => {
        const error = new Error("constructor");
        const promise = Promise.resolve(1);
        Object.defineProperty(promise, "constructor", {
            get() {
                throw error;
            },
        });
        const log = [];
        async function* generator() {
            try {
                await promise;
            } catch (reason) {
                log.push(reason);
            }
            log.push("after");
        }
        generator().next();
        log.push("sync");
        runQueuedPromiseJobs();
        expect(log).toEqual([error, "after", "sync"]);
    });

    test("takes one job for a primitive and for a settled promise", () => {
        const log = [];
        async function* generator() {
            log.push("start");
            await 1;
            log.push("after primitive");
            await Promise.resolve();
            log.push("after promise");
        }
        generator().next();
        Promise.resolve()
            .then(() => log.push("job 1"))
            .then(() => log.push("job 2"))
            .then(() => log.push("job 3"));
        log.push("sync");
        runQueuedPromiseJobs();
        expect(log).toEqual(["start", "sync", "after primitive", "job 1", "after promise", "job 2", "job 3"]);
    });

    test("awaits the operand of yield and of return", () => {
        const log = [];
        async function* generator() {
            yield Promise.resolve("yielded");
            return Promise.resolve("returned");
        }
        const iterator = generator();
        iterator.next().then(result => log.push(result));
        iterator.next().then(result => log.push(result));
        runQueuedPromiseJobs();
        expect(log).toEqual([
            { value: "yielded", done: false },
            { value: "returned", done: true },
        ]);
    });

    test("resumes a generator whose requests arrive while it awaits", () => {
        let resolvePending;
        const pending = new Promise(resolve => {
            resolvePending = resolve;
        });
        async function* generator() {
            const first = yield await pending;
            yield first;
        }
        const iterator = generator();
        const log = [];
        iterator.next().then(result => log.push(result.value));
        iterator.next("second").then(result => log.push(result.value));
        iterator.next().then(result => log.push(result.done));
        runQueuedPromiseJobs();
        expect(log).toEqual([]);
        resolvePending("first");
        runQueuedPromiseJobs();
        expect(log).toEqual(["first", "second", true]);
    });
});
