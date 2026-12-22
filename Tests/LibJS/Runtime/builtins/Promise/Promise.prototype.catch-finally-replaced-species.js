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

function callManyTimes() {
    const promise = Promise.resolve(1);
    for (let i = 0; i < 100; ++i) {
        promise.catch(() => {});
        promise.finally(() => {});
    }
    runQueuedPromiseJobs();
}

test("a replaced Promise[Symbol.species] getter is called by catch and finally after many calls", () => {
    callManyTimes();

    class Other extends Promise {}
    let calls = 0;
    let caught;
    let finallyResult;
    withReplacedProperty(
        Promise,
        Symbol.species,
        {
            get() {
                ++calls;
                return Other;
            },
        },
        () => {
            caught = Promise.resolve(1).catch(() => {});
            expect(calls).toBe(1);
            finallyResult = Promise.resolve(1).finally(() => {});
        }
    );
    expect(calls).toBe(3);
    expect(caught).toBeInstanceOf(Other);
    expect(finallyResult).toBeInstanceOf(Other);
    runQueuedPromiseJobs();
});
