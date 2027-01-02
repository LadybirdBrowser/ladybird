// Async functions and async generators run in compiled code: a call starts one there, and each resumption enters the
// code at the continuation of the await it was suspended at, with the values that the frame kept across the
// suspension.
//
// NB: The functions come from the AsyncFunction and AsyncGeneratorFunction constructors, so that each run of a test
//     (see LIBJS_TEST_REPEAT) compiles new ones.

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const AsyncGeneratorFunction = Object.getPrototypeOf(async function* () {}).constructor;

function prepared(constructor, ...parameters_and_body) {
    const function_ = new constructor(...parameters_and_body);
    jit.prepare(function_);
    return function_;
}

function settle(promise) {
    let result;
    promise.then(
        value => (result = { value }),
        error => (result = { error })
    );
    runQueuedPromiseJobs();
    return result;
}

function compile(function_, warm_up) {
    for (let i = 0; i < 10; ++i) warm_up();
    runQueuedPromiseJobs();
    expect(jit.compile(function_)).toBe(jit.enabled);
}

describe("async functions in compiled code", () => {
    test("resume where they awaited, with the values live across their awaits", () => {
        const count = prepared(
            AsyncFunction,
            "start",
            "step",
            "let total = 0; const steps = []; for (let i = start; i < start + 5; i += step) { total += await i; steps.push([i, total, jit.inCompiledCode()]); } return [total * 2, steps];"
        );
        compile(count, () => count(0, 1));
        const { value } = settle(count(10, 2));
        const [doubled, steps] = value;
        expect(doubled).toBe(72);
        expect(steps.map(([i, total]) => [i, total])).toEqual([
            [10, 10],
            [12, 22],
            [14, 36],
        ]);
        if (jit.enabled && !jit.forcesExits) expect(steps.every(([, , compiled]) => compiled)).toBeTrue();
    });

    test("suspend at the first await and whenever another job is waiting", () => {
        const run = prepared(
            AsyncFunction,
            "log",
            "value",
            `
            log.push("start");
            log.push(await value);
            Promise.resolve().then(() => log.push("job"));
            log.push(await 2);
            log.push(await 3);
        `
        );
        compile(run, () => run([], Promise.resolve(1)));
        const log = [];
        const promise = run(log, Promise.resolve(1));
        log.push("caller");
        expect(settle(promise)).toEqual({ value: undefined });
        expect(log).toEqual(["start", "caller", 1, "job", 2, 3]);
    });

    test("observe a new inherited then getter after resuming", () => {
        const read = prepared(AsyncFunction, "input", "await 0; return (await input).value;");
        const prototype = {};
        const input = Object.create(prototype);
        input.value = 1;
        compile(read, () => read(input));
        expect(settle(read(input))).toEqual({ value: 1 });

        let calls = 0;
        Object.defineProperty(prototype, "then", {
            get() {
                ++calls;
                return resolve => resolve({ value: 2 });
            },
        });
        expect(settle(read(input))).toEqual({ value: 2 });
        expect(calls).toBe(1);
    });

    test("receive the values of the promises they await", () => {
        const sum = prepared(AsyncFunction, "x", "y", "return (await x) + (await y);");
        compile(sum, () => sum(2, 3));
        expect(settle(sum(Promise.resolve(2), Promise.resolve(3)))).toEqual({ value: 5 });
        expect(settle(sum("left", "right"))).toEqual({ value: "leftright" });

        const add = prepared(
            AsyncFunction,
            "a",
            "b",
            "const x = await a; const y = await Promise.resolve(b); return x + y + (await { valueOf: () => 0 }).valueOf();"
        );
        compile(add, () => add(1, 2));
        expect(settle(add(3, 4))).toEqual({ value: 7 });
        expect(settle(add(Promise.resolve("x"), "y"))).toEqual({ value: "xy0" });
        expect(settle(add(1.5, Promise.resolve(2)))).toEqual({ value: 3.5 });
    });

    test("wait for pending promises", () => {
        const wait = prepared(
            AsyncFunction,
            "promise",
            "suffix",
            "const value = await promise; return value + suffix;"
        );
        compile(wait, () => wait(Promise.resolve(1), 1));
        let resolve;
        const promise = new Promise(r => (resolve = r));
        let result;
        wait(promise, "!").then(value => (result = value));
        runQueuedPromiseJobs();
        expect(result).toBeUndefined();
        resolve("done");
        runQueuedPromiseJobs();
        expect(result).toBe("done!");
    });

    test("reject when an awaited promise rejects or they throw", () => {
        const rethrow = prepared(
            AsyncFunction,
            "promise",
            "fail",
            "const value = await promise; if (fail) throw new TypeError(value); return value;"
        );
        compile(rethrow, () => rethrow(1, false));
        expect(settle(rethrow(5, false))).toEqual({ value: 5 });
        const rejected = settle(rethrow(Promise.reject(new RangeError("rejected")), false));
        expect(rejected.error).toBeInstanceOf(RangeError);
        expect(rejected.error.message).toBe("rejected");
        const thrown = settle(rethrow("thrown", true));
        expect(thrown.error).toBeInstanceOf(TypeError);
        expect(thrown.error.message).toBe("thrown");
    });

    test("keep this, arguments and captured bindings across awaits", () => {
        const make = new Function(
            "AsyncFunction",
            "jit",
            "let captured = 1; const async_function = async function (a, b) { const x = this.x + (await a); captured += await b; return [x, arguments.length + captured, this.x * b]; }; jit.prepare(async_function); return [async_function, () => captured];"
        );
        const [async_function, captured] = make(AsyncFunction, jit);
        compile(async_function, () => async_function.call({ x: 1 }, 2, 3));
        const before = captured();
        expect(settle(async_function.call({ x: 10 }, 20, 30, 40))).toEqual({ value: [30, 3 + before + 30, 300] });
        expect(captured()).toBe(before + 30);
    });

    test("leave compiled code where a speculation fails, and keep their state", () => {
        const add = prepared(
            AsyncFunction,
            "a",
            "b",
            "let sum = a; const sums = []; for (let i = 0; i < 3; ++i) { sum = sum + (await b); sums.push(sum); } return sums;"
        );
        compile(add, () => add(1, 2));
        expect(settle(add(1, 2))).toEqual({ value: [3, 5, 7] });
        expect(settle(add(2147483647, 1))).toEqual({ value: [2147483648, 2147483649, 2147483650] });
        expect(settle(add("a", 1))).toEqual({ value: ["a1", "a11", "a111"] });
    });

    test("suspended async functions resume after their code is discarded and compiled again", () => {
        const values = prepared(
            AsyncFunction,
            "promises",
            "const results = []; for (const promise of promises) results.push(await promise); return results;"
        );
        compile(values, () => values([1, 2]));
        const resolvers = [];
        const promises = [0, 1, 2].map(() => new Promise(resolve => resolvers.push(resolve)));
        let result;
        values(promises).then(value => (result = value));
        resolvers[0]("a");
        runQueuedPromiseJobs();
        jit.discard(values);
        resolvers[1]("b");
        runQueuedPromiseJobs();
        expect(jit.compile(values)).toBe(jit.enabled);
        resolvers[2]("c");
        runQueuedPromiseJobs();
        expect(result).toEqual(["a", "b", "c"]);
    });

    test("compile async arrow functions and async methods once they get hot", () => {
        const make = new Function(
            "return [async (x) => (await x) * 2, { async method(x) { return (await x) + this.offset; }, offset: 10 }];"
        );
        const [arrow, object] = make();
        let total = 0;
        for (let i = 0; i < 1000; ++i) {
            arrow(i).then(value => (total += value));
            object.method(i).then(value => (total += value));
        }
        runQueuedPromiseJobs();
        expect(total).toBe(999000 + 499500 + 10000);
    });
});

describe("async functions run in their call until they first await", () => {
    test("reject when evaluating a parameter throws", () => {
        const parameters = prepared(AsyncFunction, "a = (() => { throw new TypeError('parameter'); })()", "return a;");
        compile(parameters, () => parameters(1));
        let promise;
        expect(() => (promise = parameters())).not.toThrow();
        const { error } = settle(promise);
        expect(error).toBeInstanceOf(TypeError);
        expect(error.message).toBe("parameter");
        expect(settle(parameters(5))).toEqual({ value: 5 });
    });

    test("run synchronously up to the first await, and reject when they throw before it", () => {
        const steps = [];
        const make = new Function(
            "steps",
            "jit",
            "const f = async function (fail) { steps.push('body'); if (fail) throw new RangeError('before'); await 0; steps.push('after'); }; jit.prepare(f); return f;"
        );
        const f = make(steps, jit);
        compile(f, () => f(false));
        steps.length = 0;
        const promise = f(false);
        steps.push("returned");
        runQueuedPromiseJobs();
        expect(steps).toEqual(["body", "returned", "after"]);
        let thrown;
        expect(() => (thrown = f(true))).not.toThrow();
        const { error } = settle(thrown);
        expect(error).toBeInstanceOf(RangeError);
        expect(error.message).toBe("before");
        expect(settle(promise)).toEqual({ value: undefined });
    });

    test("resolve when they return without awaiting, adopting returned thenables", () => {
        const identity = prepared(AsyncFunction, "value", "return value;");
        compile(identity, () => identity(1));
        expect(settle(identity(7))).toEqual({ value: 7 });
        expect(settle(identity())).toEqual({ value: undefined });
        const thenable = { then: resolve => resolve("adopted") };
        expect(settle(identity(thenable))).toEqual({ value: "adopted" });
        expect(settle(identity(Promise.resolve("promise")))).toEqual({ value: "promise" });
        const rejected = settle(identity(Promise.reject(new SyntaxError("rejected"))));
        expect(rejected.error).toBeInstanceOf(SyntaxError);
    });

    test("catch a rejection of their first await", () => {
        const guarded = prepared(
            AsyncFunction,
            "promise",
            "try { await promise; return 'resolved'; } catch (error) { return 'caught ' + error; }"
        );
        expect(settle(guarded(Promise.reject("oops")))).toEqual({ value: "caught oops" });
        expect(settle(guarded(Promise.resolve()))).toEqual({ value: "resolved" });
    });

    test("show up once in stack traces before and after each await", () => {
        const listsItselfOnce = new Function(`return async function listsItselfOnce(pending) {
            const stacks = [new Error().stack];
            await 0;
            stacks.push(new Error().stack);
            await pending;
            stacks.push(new Error().stack);
            return stacks;
        }`)();
        const check = () => {
            let resolve;
            const pending = new Promise(r => (resolve = r));
            const result = listsItselfOnce(pending);
            runQueuedPromiseJobs();
            gc();
            resolve();
            const { value } = settle(result);
            expect(value).toHaveLength(3);
            for (const stack of value)
                expect(stack.split("\n").filter(line => line.includes("listsItselfOnce"))).toHaveLength(1);
        };
        jit.prepare(listsItselfOnce);
        check();
        compile(listsItselfOnce, () => listsItselfOnce(1));
        check();
    });

    test("a throwing promise constructor getter resumes the first await synchronously in the same frame", () => {
        const steps = [];
        async function catchInPlace(promise) {
            try {
                await promise;
            } catch (error) {
                steps.push(error);
                const stack = new Error().stack;
                await 0;
                steps.push("resumed");
                return stack;
            }
        }
        const promise = Promise.resolve();
        Object.defineProperty(promise, "constructor", {
            get() {
                throw "constructor";
            },
        });
        const result = catchInPlace(promise);
        expect(steps).toEqual(["constructor"]);
        const { value } = settle(result);
        expect(steps).toEqual(["constructor", "resumed"]);
        expect(value.split("\n").filter(line => line.includes("catchInPlace"))).toHaveLength(1);
    });
});

describe("calls of async functions", () => {
    function countOf(stack, name) {
        return stack.split("\n").filter(line => line.includes(name)).length;
    }

    test("a caller does not catch what its async callee throws", () => {
        const [caller, callee] = new Function(
            "jit",
            `const callee = async function (mode, value = mode === "parameter" ? (() => { throw new TypeError(mode); })() : 1) {
                if (mode === "before") throw new RangeError(mode);
                await 0;
                if (mode === "after") throw new EvalError(mode);
                return value;
            };
            const caller = function (mode) {
                try {
                    return [callee(mode)];
                } catch (error) {
                    return error;
                }
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit);
        const check = () => {
            const modes = [
                ["parameter", TypeError],
                ["before", RangeError],
                ["after", EvalError],
            ];
            for (const [mode, type] of modes) {
                const result = caller(mode);
                expect(result).toBeInstanceOf(Array);
                const { error } = settle(result[0]);
                expect(error).toBeInstanceOf(type);
                expect(error.message).toBe(mode);
            }
            expect(settle(caller("none")[0])).toEqual({ value: 1 });
        };
        check();
        compile(callee, () => callee("none"));
        compile(caller, () => caller("none"));
        check();
    });

    test("the caller continues with the promise once the callee awaits, returns or throws", () => {
        const steps = [];
        const [caller, callee] = new Function(
            "jit",
            "steps",
            `const callee = async function (mode) {
                steps.push("callee " + mode);
                if (mode === "throw") throw mode;
                if (mode === "await") steps.push("resumed with " + (await mode));
                return mode;
            };
            const caller = function (mode, a, b) {
                const sum = a + b;
                const promise = callee(mode);
                steps.push("caller " + (sum + a));
                return promise;
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit, steps);
        const check = () => {
            steps.length = 0;
            expect(settle(caller("return", 1, 2))).toEqual({ value: "return" });
            expect(settle(caller("throw", 3, 4))).toEqual({ error: "throw" });
            expect(steps).toEqual(["callee return", "caller 4", "callee throw", "caller 10"]);
            steps.length = 0;
            const promise = caller("await", 5, 6);
            expect(promise).toBeInstanceOf(Promise);
            expect(steps).toEqual(["callee await", "caller 16"]);
            expect(settle(promise)).toEqual({ value: "await" });
            expect(steps).toEqual(["callee await", "caller 16", "resumed with await"]);
        };
        check();
        compile(callee, () => callee("return"));
        compile(caller, () => caller("return", 1, 2));
        check();
    });

    test("callees get their this value and arguments", () => {
        const [caller, receiver] = new Function(
            "jit",
            `const receiver = {
                async method(a, b = "default", ...rest) {
                    const count = arguments.length;
                    await a;
                    return [this === receiver, a, b, rest.length, count];
                },
            };
            const strict = async function () {
                "use strict";
                return this;
            };
            const arrow = async a => [this === globalThis, a];
            const caller = function () {
                return [receiver.method(1), receiver.method(1, 2, 3, 4), strict(), strict.call(5), arrow(6)];
            };
            jit.prepare(receiver.method);
            jit.prepare(strict);
            jit.prepare(arrow);
            jit.prepare(caller);
            return [caller, receiver];`
        )(jit);
        const check = () => {
            const [few, many, strict, called, arrow] = caller().map(settle);
            expect(few).toEqual({ value: [true, 1, "default", 0, 1] });
            expect(many).toEqual({ value: [true, 1, 2, 2, 4] });
            expect(strict).toEqual({ value: undefined });
            expect(called).toEqual({ value: 5 });
            expect(arrow).toEqual({ value: [true, 6] });
        };
        check();
        compile(receiver.method, () => receiver.method(1));
        compile(caller, caller);
        check();
    });

    test("callees that need an environment, and callees that are not compiled", () => {
        const [caller, callees] = new Function(
            "jit",
            `const withEnvironment = async function (a) {
                const captured = () => a;
                await 0;
                return captured() + 1;
            };
            const withArguments = async function () {
                return arguments[0] + arguments.length;
            };
            const withEval = async function (a) {
                return eval("a") * 2;
            };
            const sloppyThis = async function () {
                return typeof this;
            };
            const callees = [withEnvironment, withArguments, withEval, sloppyThis];
            const caller = function (value) {
                return [
                    withEnvironment(value),
                    withArguments(value, 0),
                    withEval(value),
                    sloppyThis.call(value),
                    sloppyThis(),
                ];
            };
            callees.forEach(jit.prepare);
            jit.prepare(caller);
            return [caller, callees];`
        )(jit);
        const check = () => {
            expect(caller(5).map(settle)).toEqual([
                { value: 6 },
                { value: 7 },
                { value: 10 },
                { value: "object" },
                { value: "object" },
            ]);
        };
        check();
        compile(caller, () => caller(1));
        check();
        for (const callee of callees) compile(callee, () => callee(1));
        check();
    });

    test("stack traces list the caller of an async function until its first await", () => {
        const tracingCaller = new Function(
            "jit",
            `const tracedCallee = async function tracedCallee() {
                const before = new Error().stack;
                await 0;
                return [before, new Error().stack];
            };
            const tracingCaller = function tracingCaller() {
                return tracedCallee();
            };
            jit.prepare(tracedCallee);
            jit.prepare(tracingCaller);
            return tracingCaller;`
        )(jit);
        const check = () => {
            const [before, after] = settle(tracingCaller()).value;
            expect(countOf(before, "tracedCallee")).toBe(1);
            expect(countOf(before, "tracingCaller")).toBe(1);
            expect(countOf(after, "tracedCallee")).toBe(1);
            expect(countOf(after, "tracingCaller")).toBe(0);
        };
        check();
        compile(tracingCaller, tracingCaller);
        check();
    });

    test("a throwing promise constructor getter resumes the callee before its call returns", () => {
        const [caller, callee] = new Function(
            "jit",
            `const callee = async function (promise, steps) {
                try {
                    await promise;
                } catch (error) {
                    steps.push(error);
                    await 0;
                    steps.push("resumed");
                    return "done";
                }
            };
            const caller = function (promise, steps) {
                try {
                    const result = callee(promise, steps);
                    steps.push("returned");
                    return result;
                } catch {
                    steps.push("caller caught");
                }
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit);
        const check = () => {
            const steps = [];
            const promise = Promise.resolve();
            Object.defineProperty(promise, "constructor", {
                get() {
                    throw "constructor";
                },
            });
            const result = caller(promise, steps);
            expect(steps).toEqual(["constructor", "returned"]);
            expect(settle(result)).toEqual({ value: "done" });
            expect(steps).toEqual(["constructor", "returned", "resumed"]);
        };
        check();
        compile(callee, () => callee(Promise.resolve(), []));
        compile(caller, () => caller(Promise.resolve(), []));
        check();
    });

    test("a callee that resumes in its call after its code is discarded runs in the interpreter", () => {
        const [caller, callee] = new Function(
            "jit",
            `const callee = async function (promise) {
                try {
                    await promise;
                } catch {
                    return jit.inCompiledCode();
                }
            };
            const caller = function (promise) {
                return callee(promise);
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit);
        compile(callee, () => callee(Promise.resolve()));
        compile(caller, () => caller(Promise.resolve()));
        const promise = Promise.resolve();
        Object.defineProperty(promise, "constructor", {
            get() {
                jit.discard(callee);
                throw "constructor";
            },
        });
        expect(settle(caller(promise))).toEqual({ value: false });
    });

    test("the frames of a call survive a collection in the callee", () => {
        const [caller, callee] = new Function(
            "jit",
            "gc",
            `const callee = async function (object) {
                gc();
                const value = await object.value;
                gc();
                return value + object.more;
            };
            const caller = function (i) {
                const object = { value: { then: resolve => resolve(i) }, more: [i] };
                const promise = callee(object);
                return [promise, object.more.length + i];
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit, gc);
        const check = () => {
            for (let i = 0; i < 3; ++i) {
                const [promise, sum] = caller(i);
                expect(sum).toBe(i + 1);
                expect(settle(promise)).toEqual({ value: `${i}${i}` });
            }
        };
        check();
        compile(callee, () => callee({ value: 1, more: 2 }));
        compile(caller, () => caller(1));
        check();
    });

    test("async callers await their async callees", () => {
        const [caller, callee] = new Function(
            "jit",
            `const callee = async function (i, wait) {
                if (wait) await 0;
                return i * 2;
            };
            const caller = async function (count) {
                let total = 0;
                for (let i = 0; i < count; ++i) total += (await callee(i, false)) + (await callee(i, true));
                return total;
            };
            jit.prepare(callee);
            jit.prepare(caller);
            return [caller, callee];`
        )(jit);
        expect(settle(caller(10))).toEqual({ value: 180 });
        compile(callee, () => callee(1, true));
        compile(caller, () => caller(3));
        expect(settle(caller(100))).toEqual({ value: 19800 });
    });

    test("a chain of async calls that exhausts the stack rejects", () => {
        const [endless, awaiting] = new Function(
            "jit",
            `const endless = async function () {
                return endless();
            };
            const awaiting = async function () {
                return await awaiting();
            };
            jit.prepare(endless);
            jit.prepare(awaiting);
            return [endless, awaiting];`
        )(jit);
        for (const chain of [endless, awaiting]) {
            let promise;
            expect(() => (promise = chain())).not.toThrow();
            expect(settle(promise).error).toBeInstanceOf(InternalError);
        }
    });
});

describe("async generators in compiled code", () => {
    test("keep a pending return across the await of an iterator close", () => {
        let closed = 0;
        const iterable = {
            [Symbol.asyncIterator]() {
                return this;
            },
            next() {
                return { value: 17, done: false };
            },
            async return() {
                await 0;
                ++closed;
                return { value: "closed", done: true };
            },
        };
        const delegate = {
            [Symbol.asyncIterator]: iterable[Symbol.asyncIterator],
            next: iterable.next,
        };
        for (const body of ["yield x;", "return yield* delegate;"]) {
            const values = prepared(
                AsyncGeneratorFunction,
                "iterable",
                "delegate",
                `for await (const x of iterable) ${body}`
            );
            compile(values, () => {
                const generator = values(iterable, delegate);
                generator.next();
                generator.return(1);
            });
            closed = 0;
            const generator = values(iterable, delegate);
            expect(settle(generator.next()).value).toEqual({ value: 17, done: false });
            const token = {};
            const { value } = settle(generator.return(Promise.resolve(token)));
            expect(closed).toBe(1);
            expect(value.done).toBeTrue();
            expect(value.value).toBe(token);
        }
    });

    test("yield and await with the values live across both", () => {
        const values = prepared(
            AsyncGeneratorFunction,
            "count",
            "let total = 0; for (let i = 0; i < count; ++i) { total += await i; yield [i, total, jit.inCompiledCode()]; } return total;"
        );
        const collect = async generator => {
            const results = [];
            for await (const value of generator) results.push(value);
            return results;
        };
        compile(values, () => collect(values(3)));
        const { value } = settle(collect(values(4)));
        expect(value.map(([i, total]) => [i, total])).toEqual([
            [0, 0],
            [1, 1],
            [2, 3],
            [3, 6],
        ]);
        if (jit.enabled && !jit.forcesExits) expect(value.every(([, , compiled]) => compiled)).toBeTrue();

        const generator = values(2);
        const first = settle(generator.next()).value;
        expect(first.done).toBeFalse();
        expect(first.value.slice(0, 2)).toEqual([0, 0]);
        settle(generator.next());
        expect(settle(generator.next()).value).toEqual({ value: 1, done: true });
    });

    test("receive the values passed to next and finish through return", () => {
        const accumulate = prepared(
            AsyncGeneratorFunction,
            "let total = 0; while (true) { const value = await (yield total); if (value === undefined) return total; total += value; }"
        );
        compile(accumulate, () => {
            const generator = accumulate();
            generator.next();
            generator.next(1);
            generator.next();
        });
        const generator = accumulate();
        expect(settle(generator.next(100)).value).toEqual({ value: 0, done: false });
        expect(settle(generator.next(Promise.resolve(5))).value).toEqual({ value: 5, done: false });
        expect(settle(generator.next(0.5)).value).toEqual({ value: 5.5, done: false });
        expect(settle(generator.next()).value).toEqual({ value: 5.5, done: true });

        const returned = accumulate();
        settle(returned.next());
        expect(settle(returned.return(7)).value).toEqual({ value: 7, done: true });
        expect(settle(returned.next()).value).toEqual({ value: undefined, done: true });
    });
});
