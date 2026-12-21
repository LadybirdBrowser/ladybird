describe("await of a pending promise", () => {
    test("awaits and then() callbacks of one promise resume in the order they were added", () => {
        const log = [];
        let resolve;
        const promise = new Promise(r => {
            resolve = r;
        });
        async function awaiter(name) {
            log.push(`${name} got ${await promise}`);
        }
        awaiter("first await");
        promise.then(value => log.push(`first then got ${value}`));
        awaiter("second await");
        promise.then(value => log.push(`second then got ${value}`));
        runQueuedPromiseJobs();
        expect(log).toEqual([]);

        resolve(1);
        expect(log).toEqual([]);
        runQueuedPromiseJobs();
        expect(log).toEqual(["first await got 1", "first then got 1", "second await got 1", "second then got 1"]);
    });

    test("a rejection is thrown into the function and counts as handled", () => {
        let reject;
        const promise = new Promise((_, r) => {
            reject = r;
        });
        let caught;
        (async () => {
            try {
                await promise;
            } catch (error) {
                caught = error;
            }
        })();
        runQueuedPromiseJobs();

        const error = new Error("rejected");
        reject(error);
        expect(caught).toBeUndefined();
        runQueuedPromiseJobs();
        expect(caught).toBe(error);
    });

    test("a function resumes after each of many awaits", () => {
        const resolvers = [];
        let sum = 0;
        let done = false;
        (async () => {
            for (let i = 0; i < 50; ++i) {
                sum += await new Promise(resolve => {
                    resolvers.push(resolve);
                });
            }
            done = true;
        })();
        for (let i = 0; i < 50; ++i) {
            runQueuedPromiseJobs();
            expect(resolvers).toHaveLength(i + 1);
            resolvers[i](i);
        }
        expect(done).toBeFalse();
        runQueuedPromiseJobs();
        expect(done).toBeTrue();
        expect(sum).toBe(1225);
    });

    test("the function resumes one job after the promise is settled", () => {
        const log = [];
        let resolve;
        const promise = new Promise(r => {
            resolve = r;
        });
        (async () => {
            await promise;
            log.push("await");
        })();
        resolve();
        Promise.resolve()
            .then(() => log.push("tick 1"))
            .then(() => log.push("tick 2"));
        runQueuedPromiseJobs();
        expect(log).toEqual(["await", "tick 1", "tick 2"]);
    });
});

test("an awaited value survives later suspensions in the expression and in finally", () => {
    const identity = async value => await value;
    async function sum() {
        try {
            return await identity((await identity(1)) + (await identity(2)));
        } finally {
            await identity(4);
        }
    }

    let result;
    sum().then(value => (result = value));
    runQueuedPromiseJobs();
    expect(result).toBe(3);
});
