for (const method of ["all", "allSettled", "any", "race"]) {
    test(`Promise.${method} reacts asynchronously even to fulfilled inputs`, () => {
        for (const input of [42, Promise.resolve(42)]) {
            const log = [];
            Promise[method]([input]).then(() => log.push("result"));
            Promise.resolve().then(() => log.push("marker"));
            runQueuedPromiseJobs();
            expect(log).toEqual(["marker", "result"]);
        }
    });
}

test("collected values survive both queued and pending reactions", () => {
    const { promise, resolve } = Promise.withResolvers();
    let result;
    Promise.all([promise, Promise.resolve({ key: "value" }), promise]).then(values => {
        result = values;
    });
    gc();
    runQueuedPromiseJobs();
    gc();
    expect(result).toBeUndefined();
    resolve(42);
    runQueuedPromiseJobs();
    expect(result).toEqual([42, { key: "value" }, 42]);
});

test("saved allSettled callbacks cannot write to the returned array", () => {
    let reject;
    const input = Promise.resolve();
    input.then = (onFulfilled, onRejected) => {
        reject = onRejected;
        onFulfilled(undefined);
    };
    let results;
    Promise.allSettled([input, 2]).then(values => {
        results = values;
    });
    runQueuedPromiseJobs();
    expect(results[0]).toEqual({ status: "fulfilled", value: undefined });
    results.length = 0;
    expect(reject(1)).toBeUndefined();
    expect(results).toEqual([]);
});

test("Promise.any collects rejections in input order, including undefined", () => {
    const { promise, reject } = Promise.withResolvers();
    const input = Promise.resolve();
    input.then = (_, onRejected) => {
        onRejected(undefined);
        onRejected("ignored");
    };
    let error;
    Promise.any([promise, input, Promise.reject(3)]).catch(reason => {
        error = reason;
    });
    runQueuedPromiseJobs();
    expect(error).toBeUndefined();
    reject(1);
    runQueuedPromiseJobs();
    expect(error).toBeInstanceOf(AggregateError);
    expect(error.errors).toEqual([1, undefined, 3]);
    expect(Object.getOwnPropertyDescriptor(error, "errors").enumerable).toBeFalse();
});

test("a combinator observes a change to then between iterations", () => {
    const originalThen = Promise.prototype.then;
    function* inputs() {
        yield Promise.resolve(1);
        Promise.prototype.then = function (onFulfilled) {
            onFulfilled(3);
        };
        yield Promise.resolve(2);
    }
    let promise;
    try {
        promise = Promise.all(inputs());
    } finally {
        Promise.prototype.then = originalThen;
    }
    let result;
    promise.then(values => {
        result = values;
    });
    runQueuedPromiseJobs();
    expect(result).toEqual([1, 3]);
});

test("a combinator checks the species of promises wrapping primitives on every iteration", () => {
    const species = Object.getOwnPropertyDescriptor(Promise, Symbol.species);
    let calls = 0;
    function* inputs() {
        yield 1;
        Object.defineProperty(Promise, Symbol.species, {
            configurable: true,
            get() {
                ++calls;
                return Promise;
            },
        });
        yield 2;
    }
    try {
        Promise.all(inputs());
    } finally {
        Object.defineProperty(Promise, Symbol.species, species);
    }
    expect(calls).toBe(1);
    runQueuedPromiseJobs();
});

test("Promise.all closes an array iterator at the next element if then throws", () => {
    const iteratorPrototype = Object.getPrototypeOf([][Symbol.iterator]());
    const input = Promise.resolve();
    let next;
    input.then = () => {
        iteratorPrototype.return = function () {
            next = this.next();
            return {};
        };
        throw "stop";
    };
    let result;
    try {
        result = Promise.all([input, 42]);
    } finally {
        delete iteratorPrototype.return;
    }
    let reason;
    result.catch(error => {
        reason = error;
    });
    runQueuedPromiseJobs();
    expect(next).toEqual({ value: 42, done: false });
    expect(reason).toBe("stop");
});

test("an observable then lookup can change the species of a promise", () => {
    const input = Promise.resolve(42);
    const log = [];
    Object.defineProperty(input, "then", {
        get() {
            log.push("then");
            input.constructor = {
                get [Symbol.species]() {
                    log.push("species");
                    return Promise;
                },
            };
            return Promise.prototype.then;
        },
    });
    Promise.all([input]).then(values => log.push(values[0]));
    expect(log).toEqual(["then", "species"]);
    runQueuedPromiseJobs();
    expect(log).toEqual(["then", "species", 42]);
});
