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
        Promise.resolve(promise);
        Promise.resolve(i);
    }
}

test("a replaced Promise.prototype.constructor is read by resolve of a promise after many calls", () => {
    callManyTimes();

    const promise = Promise.resolve(1);
    let calls = 0;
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
            expect(Promise.resolve(promise)).toBe(promise);
        }
    );
    expect(calls).toBe(1);
});
