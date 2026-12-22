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

function callThenManyTimes() {
    const promise = Promise.resolve(1);
    for (let i = 0; i < 100; ++i) promise.then(() => {});
    runQueuedPromiseJobs();
}

test("a replaced Promise.prototype.constructor is read by then after many calls", () => {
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
