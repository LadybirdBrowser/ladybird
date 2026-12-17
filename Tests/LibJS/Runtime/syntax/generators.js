describe("parsing freestanding generators", () => {
    test("simple", () => {
        expect(`function* foo() {}`).toEval();
        expect(`function *foo() {}`).toEval();
        expect(`function
            *foo() {}`).toEval();

        expect(`function *await() {}`).toEval();
        expect(`function *yield() {}`).toEval();
    });
    test("yield expression", () => {
        expect(`function* foo() { yield; }`).toEval();
        expect(`function* foo() { yield (yield); }`).toEval();
        expect(`function* foo() { yield (yield foo); }`).toEval();
        expect(`function foo() { yield; }`).toEval();
        expect(`function foo() { yield 3; }`).not.toEval();
    });

    test("yield expression only gets the first expression", () => {
        expect("function* foo() { yield 2,3 }").toEval();
        expect("function* foo() { ({...yield yield, }) }").toEval();
    });

    test("yield expression preserves for-loop no-In context", () => {
        expect("function* foo() { for (yield '' in {}; ;); }").not.toEval();
        expect("function* foo() { for (yield * '' in {}; ;); }").not.toEval();
    });

    test("yield-from expression", () => {
        expect(`function* foo() { yield *bar; }`).toEval();
        expect(`function* foo() { yield *(yield); }`).toEval();
        expect(`function* foo() { yield
            *bar; }`).not.toEval();
        expect(`function foo() { yield
            *bar; }`).toEval();
    });
});

describe("parsing object literal generator functions", () => {
    test("simple", () => {
        expect(`x = { *foo() { } }`).toEval();
        expect(`x = { * foo() { } }`).toEval();
        expect(`x = { *
                foo() { } }`).toEval();
    });
    test("yield", () => {
        expect(`x = { foo() { yield; } }`).toEval();
        expect(`x = { *foo() { yield; } }`).toEval();
        expect(`x = { *foo() { yield 42; } }`).toEval();
        expect(`x = { foo() { yield 42; } }`).not.toEval();
        expect(`x = { *foo() { yield (yield); } }`).toEval();
        expect(`x = { *
                foo() { yield (yield); } }`).toEval();
    });
});

describe("parsing classes with generator methods", () => {
    test("simple", () => {
        expect(`class Foo { *foo() {} }`).toEval();
        expect(`class Foo { static *foo() {} }`).toEval();
        expect(`class Foo { *foo() { yield; } }`).toEval();
        expect(`class Foo { *foo() { yield 42; } }`).toEval();
        expect(`class Foo { *constructor() { yield 42; } }`).not.toEval();
    });
});

test("function expression names equal to 'yield'", () => {
    expect(`function *foo() { (function yield() {}); }`).toEval();
    expect(`function f() { (function* yield() {}); }`).not.toEval();
    expect(`var g = function* yield() {};`).not.toEval();
    expect(`function *foo() { function yield() {} }`).not.toEval();
});

test("generator instances use the intrinsic prototype when function prototype is not an object", () => {
    function* generator() {}
    const GeneratorPrototype = Object.getPrototypeOf(generator).prototype;

    for (const prototype of [undefined, null, false, "", Symbol(), 1]) {
        generator.prototype = prototype;
        expect(Object.getPrototypeOf(generator())).toBe(GeneratorPrototype);
    }
});

test("return and throw before the first next complete the generator without running its body", () => {
    let entered = false;
    function* generator() {
        entered = true;
        yield 1;
    }

    const returned = generator();
    expect(returned.return(2)).toEqual({ value: 2, done: true });
    expect(() => returned.throw(new Error("after return"))).toThrowWithMessage(Error, "after return");
    expect(returned.next()).toEqual({ value: undefined, done: true });

    const thrown = generator();
    expect(() => thrown.throw(new Error("before next"))).toThrowWithMessage(Error, "before next");
    expect(thrown.return(3)).toEqual({ value: 3, done: true });
    expect(thrown.next()).toEqual({ value: undefined, done: true });
    expect(entered).toBeFalse();
});

test("yield-star yields delegated iterator results directly", () => {
    const firstResult = { value: 1 };
    const terminalResult = { value: 34, done: true };
    const iterator = {
        index: 0,
        next() {
            return this.index++ === 0 ? firstResult : terminalResult;
        },
    };
    const iterable = {
        [Symbol.iterator]() {
            return iterator;
        },
    };

    function* generator() {
        return yield* iterable;
    }

    const outer = generator();
    expect(outer.next()).toBe(firstResult);
    expect(outer.next()).toEqual({ value: 34, done: true });
});

test("yield-star does not get value from non-terminal sync results", () => {
    let log = "";
    let count = 1;
    const iterator = {
        next() {
            log += "n";
            return {
                get done() {
                    log += "d";
                    return count-- === 0;
                },
                get value() {
                    log += "v";
                    return 42;
                },
            };
        },
        [Symbol.iterator]() {
            log += "i";
            return this;
        },
    };

    function* generator() {
        return yield* iterator;
    }

    const outer = generator();
    const firstResult = outer.next();
    expect(log).toBe("ind");
    expect(firstResult.value).toBe(42);
    expect(log).toBe("indv");
    expect(outer.next()).toEqual({ value: 42, done: true });
    expect(log).toBe("indvndv");
});

test("yield-star closes an iterator without a throw method when the last result has no done property", () => {
    let log = "";
    const iterator = {
        next() {
            log += "n";
            return { value: 1 };
        },
        return() {
            log += "r";
            return {};
        },
        [Symbol.iterator]() {
            return this;
        },
    };

    function* generator() {
        yield* iterator;
    }

    const outer = generator();
    outer.next();
    expect(() => outer.throw(new Error("thrown"))).toThrow(TypeError);
    expect(log).toBe("nr");
});

test("yield-star calls next with one undefined argument first, and then with what it is resumed with", () => {
    const calls = [];
    const iterator = {
        next(...args) {
            calls.push(args);
            return { done: calls.length > 2, value: calls.length };
        },
        [Symbol.iterator]() {
            return this;
        },
    };

    function* generator() {
        return yield* iterator;
    }

    const outer = generator();
    expect(outer.next(123)).toEqual({ value: 1, done: false });
    expect(outer.next(456)).toEqual({ value: 2, done: false });
    expect(outer.next(789)).toEqual({ value: 3, done: true });
    expect(calls).toEqual([[undefined], [456], [789]]);
});

test("yield-star of an empty iterable", () => {
    function* generator() {
        return yield* [];
    }
    expect(generator().next()).toEqual({ value: undefined, done: true });
});

test("yield-star forwards throw() and return() after the first yield", () => {
    const log = [];
    const iterator = {
        next() {
            log.push("next");
            return { done: false, value: "next" };
        },
        throw(value) {
            log.push(`throw ${value}`);
            return { done: false, value: "thrown" };
        },
        return(value) {
            log.push(`return ${value}`);
            return { done: true, value: "returned" };
        },
        [Symbol.iterator]() {
            return this;
        },
    };

    function* generator() {
        yield* iterator;
    }

    const outer = generator();
    expect(outer.return(1)).toEqual({ value: 1, done: true });
    expect(log).toEqual([]);

    const started = generator();
    expect(started.next()).toEqual({ value: "next", done: false });
    expect(started.throw(2)).toEqual({ value: "thrown", done: false });
    expect(started.return(3)).toEqual({ value: "returned", done: true });
    expect(log).toEqual(["next", "throw 2", "return 3"]);
});
