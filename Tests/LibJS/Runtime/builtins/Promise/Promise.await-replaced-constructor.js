// NB: Replacing an intrinsic stops the realm from taking the fast paths that skip reading it, so each test of a
//     replacement after many calls starts in a realm of its own, in a file of its own.

function withReplacedProperty(object, key, descriptor, callback) {
    const original = Object.getOwnPropertyDescriptor(object, key);
    Object.defineProperty(object, key, { configurable: true, ...descriptor });
    try {
        return callback();
    } finally {
        Object.defineProperty(object, key, original);
    }
}

async function awaitManyTimes(promise) {
    for (let i = 0; i < 100; ++i) await promise;
}

test("a replaced Promise.prototype.constructor getter is called by await of a settled promise after many awaits", () => {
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
