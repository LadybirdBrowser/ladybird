test("async yield* calls next with one undefined argument first, and then with what it is resumed with", () => {
    const calls = [];
    const delegate = {
        [Symbol.asyncIterator]() {
            return this;
        },
        next(...args) {
            calls.push(args);
            return Promise.resolve({ value: calls.length, done: calls.length > 2 });
        },
    };
    async function* outer() {
        return yield* delegate;
    }

    const results = [];
    const iterator = outer();
    iterator.next(123).then(result => results.push(result));
    iterator.next(456).then(result => results.push(result));
    iterator.next(789).then(result => results.push(result));
    runQueuedPromiseJobs();
    expect(results).toEqual([
        { value: 1, done: false },
        { value: 2, done: false },
        { value: 3, done: true },
    ]);
    expect(calls).toEqual([[undefined], [456], [789]]);
});

test("async yield* rejects with the rejection of the first next", () => {
    const reason = {};
    const delegate = {
        [Symbol.asyncIterator]() {
            return this;
        },
        next() {
            return Promise.reject(reason);
        },
    };
    async function* outer() {
        yield* delegate;
    }

    let rejection;
    outer()
        .next()
        .catch(error => (rejection = error));
    runQueuedPromiseJobs();
    expect(rejection).toBe(reason);
});
