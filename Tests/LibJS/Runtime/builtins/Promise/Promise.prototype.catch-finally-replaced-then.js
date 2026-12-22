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

test("a replaced Promise.prototype.then is called by catch and finally after many calls", () => {
    callManyTimes();

    const originalThen = Promise.prototype.then;
    const calls = [];
    withReplacedProperty(
        Promise.prototype,
        "then",
        {
            value: function (onFulfilled, onRejected) {
                calls.push([typeof onFulfilled, typeof onRejected]);
                return originalThen.call(this, onFulfilled, onRejected);
            },
        },
        () => {
            Promise.resolve(1).catch(() => {});
            Promise.resolve(1).finally(() => {});
            Promise.resolve(1).finally(5);
        }
    );
    expect(calls).toEqual([
        ["undefined", "function"],
        ["function", "function"],
        ["number", "number"],
    ]);
    runQueuedPromiseJobs();
});
