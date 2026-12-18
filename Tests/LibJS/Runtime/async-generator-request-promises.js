describe("the promise of an async generator request", () => {
    test("is rejected when the receiver is not an async generator", () => {
        async function* generator() {}
        const prototype = Object.getPrototypeOf(generator.prototype);
        for (const method of ["next", "return", "throw"]) {
            const promise = prototype[method].call({});
            expect(Object.getPrototypeOf(promise)).toBe(Promise.prototype);
            let reason;
            promise.catch(error => {
                reason = error;
            });
            runQueuedPromiseJobs();
            expect(reason).toBeInstanceOf(TypeError);
        }
    });

    test("is fulfilled with an iterator result for each request in order", () => {
        async function* generator() {
            const first = yield 1;
            const second = yield first * 2;
            return second * 2;
        }
        const iterator = generator();
        const results = [];
        for (const argument of [undefined, 10, 100, 1000]) {
            iterator.next(argument).then(result => results.push(result));
        }
        runQueuedPromiseJobs();
        expect(results).toEqual([
            { value: 1, done: false },
            { value: 20, done: false },
            { value: 200, done: true },
            { value: undefined, done: true },
        ]);
    });

    test("is rejected when the generator throws", () => {
        const error = new Error("thrown");
        async function* generator() {
            yield 1;
            throw error;
        }
        const iterator = generator();
        const log = [];
        iterator.next().then(result => log.push(result.value));
        iterator.next().then(
            () => log.push("fulfilled"),
            reason => log.push(reason)
        );
        iterator.next().then(result => log.push(result.done));
        runQueuedPromiseJobs();
        expect(log).toEqual([1, error, true]);
    });

    test("is rejected by throw() on a generator that has not started", () => {
        async function* generator() {
            yield 1;
        }
        const iterator = generator();
        const error = new Error("thrown");
        let reason;
        iterator.throw(error).catch(value => {
            reason = value;
        });
        let result;
        iterator.next().then(value => {
            result = value;
        });
        runQueuedPromiseJobs();
        expect(reason).toBe(error);
        expect(result).toEqual({ value: undefined, done: true });
    });

    function withInheritedThen(descriptor, callback) {
        Object.defineProperty(Object.prototype, "then", { configurable: true, ...descriptor });
        try {
            callback();
        } finally {
            delete Object.prototype.then;
        }
    }

    test("adopts an iterator result that inherits a callable then", () => {
        async function* generator() {
            yield 1;
        }
        let result;
        generator()
            .next()
            .then(value => {
                result = value;
            });
        withInheritedThen(
            {
                value(resolve) {
                    resolve(Object.hasOwn(this, "done") ? `adopted ${this.value}` : "other");
                },
            },
            runQueuedPromiseJobs
        );
        expect(result).toBe("adopted 1");
    });

    test("is rejected when getting then of the iterator result throws", () => {
        async function* generator() {
            yield 1;
        }
        const error = new Error("thrown");
        let reason;
        generator()
            .next()
            .catch(value => {
                reason = value;
            });
        withInheritedThen(
            {
                get() {
                    if (Object.hasOwn(this, "done")) throw error;
                },
            },
            runQueuedPromiseJobs
        );
        expect(reason).toBe(error);
    });
});
