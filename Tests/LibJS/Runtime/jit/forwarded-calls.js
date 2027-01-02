// JIT code inlines functions called through Function.prototype.call,
// Function.prototype.apply with the caller's arguments, proxies and bound functions,
// as the interpreter saw them forward their calls. These tests run every
// function many times, so that with a low JIT threshold they are compiled.

const iterations = 100;

describe("calls forwarded to inlined functions", () => {
    test("Function.prototype.call", () => {
        const object = {
            base: 1,
            add(a, b) {
                return this.base + a + b;
            },
        };
        function caller(i) {
            return object.add.call(object, i, 2);
        }
        function withoutArguments() {
            return object.add.call();
        }
        for (let i = 0; i < iterations; ++i) {
            expect(caller(i)).toBe(i + 3);
            expect(withoutArguments()).toBeNaN();
        }
        // Another function, another receiver and a primitive receiver.
        const add = object.add;
        object.add = function (a, b) {
            return a * b;
        };
        expect(caller(5)).toBe(10);
        object.add = add;
        expect(caller.call(null, 5)).toBe(8);
        expect(add.call(3, 1, 1)).toBeNaN();
    });

    test("apply forwards packed values and falls back before observable reads", () => {
        function forward(target, args) {
            return target.apply(10, args);
        }
        function add(first, last) {
            "use strict";
            return [this, arguments.length, first, last];
        }
        const values = [1, 2];
        for (let i = 0; i < iterations; ++i) {
            values[1] = i;
            expect(forward(add, values)).toEqual([10, 2, 1, i]);
        }
        expect(forward(add, [])).toEqual([10, 0, undefined, undefined]);
        function collect(...args) {
            return args;
        }
        for (const length of [16, 17]) {
            const args = Array.from({ length }, (_, i) => i);
            expect(forward(collect, args)).toEqual(args);
        }
        expect(forward(Math.max, [4, 9])).toBe(9);
        let reads = 0;
        const holey = [, 1];
        Object.setPrototypeOf(holey, {
            get 0() {
                ++reads;
                holey[1] = 4;
                return 3;
            },
        });
        expect(forward(add, holey)).toEqual([10, 2, 3, 4]);
        expect(reads).toBe(1);
        const proxy = new Proxy(values, {
            get(target, key) {
                if (key === "length") throw new Error("length");
                return target[key];
            },
        });
        expect(() => forward(add, proxy)).toThrowWithMessage(Error, "length");
        add.apply = (receiver, args) => receiver + args[0];
        expect(forward(add, values)).toBe(11);
    });

    test("forwarding an empty arguments object guards the count", () => {
        function count() {
            return arguments.length;
        }
        function forward() {
            return count.apply(null, arguments);
        }
        for (let i = 0; i < iterations; ++i) expect(forward()).toBe(0);
        expect(forward(1, 2)).toBe(2);
        expect(forward()).toBe(0);
    });

    test("Function.prototype.apply with a fresh array literal", () => {
        const receiver = { base: 7 };
        const target = {
            sum(a, b) {
                return this.base + a + b + arguments.length;
            },
        };
        function forward(i) {
            return target.sum.apply(receiver, [i++, i]);
        }
        for (let i = 0; i < iterations; ++i) expect(forward(i)).toBe(2 * i + 10);
        target.sum = (a, b) => a * b;
        expect(forward(5)).toBe(30);
        target.sum.apply = (object, array) => [object.base, array];
        expect(forward(5)).toEqual([7, [5, 6]]);
    });

    test("apply reads the array after a store or an accessor definition", () => {
        function subtract(a, b) {
            return a - b;
        }
        function forward(i, update) {
            const values = [i, 1];
            update(values);
            return subtract.apply(null, values);
        }
        function store(values) {
            values[1] = 3;
        }
        for (let i = 0; i < iterations; ++i) expect(forward(i, store)).toBe(i - 3);
        expect(() =>
            forward(5, values => {
                Object.defineProperty(values, 0, {
                    get() {
                        throw new Error("argument");
                    },
                });
            })
        ).toThrowWithMessage(Error, "argument");
    });

    test("Function.prototype.apply with the caller's arguments", () => {
        const target = {
            base: 1,
            inner(a, b, c) {
                return this.base + a + b + c;
            },
        };
        function forward() {
            return target.inner.apply(target, arguments);
        }
        for (let i = 0; i < iterations; ++i) expect(forward(i, 2, 3)).toBe(i + 6);
        // Other argument counts than the ones seen.
        expect(forward(1, 2)).toBeNaN();
        expect(forward(1, 2, 3, 4)).toBe(7);
        expect(forward()).toBeNaN();
        for (let i = 0; i < iterations; ++i) expect(forward(i, 2, 3)).toBe(i + 6);
    });

    test("bound functions", () => {
        const object = { base: 10 };
        function add(a, b, c) {
            return this.base + a + b + c;
        }
        const bound = add.bind(object, 1);
        function caller(i) {
            return bound(i, 2);
        }
        for (let i = 0; i < iterations; ++i) expect(caller(i)).toBe(i + 13);
        const strictBound = function (a) {
            "use strict";
            return [this, a];
        }.bind(5, 6);
        function strictCaller() {
            return strictBound();
        }
        for (let i = 0; i < iterations; ++i) expect(strictCaller()).toEqual([5, 6]);
    });

    test("exits in forwarded callees", () => {
        const target = {
            inner(a, b, c) {
                if (a > 1000) {
                    // Never ran while warming up.
                    return [a, b, c, this === target];
                }
                return a + b + c;
            },
        };
        function forward() {
            return target.inner.apply(target, arguments);
        }
        function viaCall(a, b) {
            return target.inner.call(target, a, b, 3);
        }
        for (let i = 0; i < iterations; ++i) {
            expect(forward(i, 2, 3)).toBe(i + 5);
            expect(viaCall(i, 2)).toBe(i + 5);
        }
        expect(forward(2000, 2, 3)).toEqual([2000, 2, 3, true]);
        expect(viaCall(2000, 2)).toEqual([2000, 2, 3, true]);
    });

    test("exceptions and stack traces of forwarded calls", () => {
        const object = {
            check(value) {
                if (value % 5 === 4) throw new Error(`bad ${value}`);
                return value;
            },
        };
        function caller(i) {
            try {
                return object.check.call(object, i);
            } catch (error) {
                return error.message;
            }
        }
        for (let i = 0; i < iterations; ++i) expect(caller(i)).toBe(i % 5 === 4 ? `bad ${i}` : i);
    });

    test("forwarded closure calls in loops after a hoisted check exited", () => {
        function make(offset) {
            return function (index) {
                return index + offset;
            };
        }
        function run(elements, callback, isValue) {
            let result = 0;
            for (let i = 0; i < elements.length; ++i) result = isValue ? callback : callback.call(elements[i], i);
            return result;
        }
        const elements = [1, 2, 3, 4];
        jit.prepare(run);
        for (let i = 0; i < iterations; ++i) expect(run(elements, make(i), false)).toBe(i + 3);
        expect(jit.compile(run)).toBe(jit.enabled);
        // NB: The loop never calls a callback that it takes as the value, so the checks of the call may not run
        //     before the loop. The first code exits there, and the second code leaves them in the loop.
        for (let compile = 0; compile < 2; ++compile) {
            expect(run(elements, 1424, true)).toBe(1424);
            expect(run(elements, make(5), false)).toBe(8);
            jit.discard(run);
            expect(jit.compile(run)).toBe(jit.enabled);
        }
        expect(run(elements, 1424, true)).toBe(1424);
        expect(run(elements, make(5), false)).toBe(8);
    });
});

test("dynamic calls of functions bound to different receivers", () => {
    function invoke(fn, x) {
        return fn(x, 2);
    }
    function add(x, y) {
        return this.base + x + y;
    }
    function strict(x, y) {
        "use strict";
        return this + x * y;
    }
    function capture(x) {
        return () => this.base + x;
    }
    for (let i = 0; i < iterations; ++i) {
        const receiver = { base: i };
        expect(invoke(add.bind(receiver), 3)).toBe(i + 5);
        expect(invoke(strict.bind(i), 3)).toBe(i + 6);
        expect(invoke(capture.bind(receiver), 3)()).toBe(i + 3);
    }
    const bound = add.bind({ base: 10 });
    expect(invoke(bound.bind({ base: 20 }), 3)).toBe(15);
    expect(invoke(bound.bind(null, 4), 3)).toBe(17);
    expect(invoke(Math.max.bind(null), 3)).toBe(3);
    const throwing = function () {
        throw this;
    }.bind(bound);
    let thrown;
    try {
        invoke(throwing, 3);
    } catch (error) {
        thrown = error;
    }
    expect(thrown).toBe(bound);
});

test("bound calls preserve primitive receivers and arguments on fallback", () => {
    const invoke = new Function("f", "x", "return f(x, 2)");
    const strict = new Function("x", "y", '"use strict"; return [this, x, y, arguments.length]');
    const sloppy = new Function("return this");
    jit.prepare(invoke);
    for (let i = 0; i < 30; ++i) invoke((i % 2 ? strict : sloppy).bind({ i }), i);
    expect(jit.compile(invoke)).toBe(jit.enabled);
    for (const value of [null, undefined, false, 3, "hello", Symbol("a"), 4n]) {
        const result = invoke(strict.bind(value), 9);
        expect(result[0]).toBe(value);
        expect(result.slice(1)).toEqual([9, 2, 2]);
        const receiver = invoke(sloppy.bind(value), 9);
        if (value == null) expect(receiver).toBe(globalThis);
        else expect(receiver.valueOf()).toBe(value);
    }
    const target = { x: 30 };
    function capture(x) {
        gc();
        return () => this.x + x;
    }
    for (let i = 0; i < 5; i++) {
        const closure = invoke(capture.bind(target), i);
        gc();
        expect(closure()).toBe(30 + i);
    }
    const spy = new Proxy(strict, {
        apply(fn, receiver, args) {
            return [receiver, ...args];
        },
    });
    expect(invoke(spy.bind(target), 4)).toEqual([target, 4, 2]);
    class Constructor {}
    expect(() => invoke(Constructor.bind(null), 1)).toThrow(TypeError);
    expect(invoke(strict.bind(target, 7), 3)).toEqual([target, 7, 3, 3]);
});

test("a forwarded proxy call picks up an inherited apply trap", () => {
    const prototype = {};
    const receiver = {
        value: 42,
        method: new Proxy(function (x) {
            return this.value + x;
        }, Object.create(prototype)),
    };
    function invoke(x) {
        return receiver.method(x);
    }
    for (let i = 0; i < iterations; ++i) expect(invoke(i)).toBe(42 + i);
    prototype.apply = (target, receiver, args) => receiver.value - args[0];
    expect(invoke(1)).toBe(41);
});

test("a proxy call checks the callee and the value of its apply trap", () => {
    const handler = {
        apply(target, receiver, args) {
            return target(args[0]);
        },
    };
    const proxy = new Proxy(x => x + 1, handler);
    function invoke(f, x) {
        return f(x);
    }
    for (let i = 0; i < iterations; ++i) expect(invoke(proxy, i)).toBe(i + 1);
    handler.apply = () => 42;
    expect(invoke(proxy, 0)).toBe(42);
    expect(invoke(new Proxy(x => x - 1, {}), 0)).toBe(-1);
});

test("inlined apply traps see a fresh array, the handler and the original receiver", () => {
    const handler = {
        apply(target, receiver, args) {
            return [this, target, receiver, args];
        },
    };
    function f() {}
    const { proxy, revoke } = Proxy.revocable(f, handler);
    const receiver = { proxy };
    function invoke(value) {
        return receiver.proxy(value);
    }
    let previous;
    for (let i = 0; i < iterations; ++i) {
        const [self, target, object, args] = invoke(i);
        expect(self).toBe(handler);
        expect(target).toBe(f);
        expect(object).toBe(receiver);
        expect(args).not.toBe(previous);
        expect(args).toEqual([i]);
        previous = args;
    }
    revoke();
    expect(() => invoke(0)).toThrow(TypeError);
});

test("a proxy call reads apply once, even if the getter revokes the proxy", () => {
    let lookups = 0;
    function add(value) {
        return this.base + value;
    }
    const { proxy, revoke } = Proxy.revocable(add, {
        get apply() {
            if (++lookups === iterations + 1) revoke();
            return lookups % 2 ? undefined : Reflect.apply;
        },
    });
    const receiver = { base: 42, add: proxy };
    function invoke(value) {
        return receiver.add(value);
    }
    for (let i = 0; i <= iterations; ++i) expect(invoke(i)).toBe(42 + i);
    expect(() => invoke(0)).toThrow(TypeError);
    expect(lookups).toBe(iterations + 1);
});

test("stack overflow unwinds bound calls", () => {
    function bounce(f) {
        return f(f);
    }
    const bound = bounce.bind({});
    expect(() => bounce(bound)).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
    expect(bounce(() => 42)).toBe(42);
});

test("dynamic calls of bound native and bound bound functions", () => {
    const invoke = new Function("f", "a", "b", "const result = f(a, b); return result;");
    const strict = new Function("a", "b", '"use strict"; return [this, a, b];');
    const receiver = { x: 1 };
    const cases = [
        [strict.bind(receiver).bind({}), [2, 3], [receiver, 2, 3]],
        [strict.bind(5).bind(6).bind(7), [2, 3], [5, 2, 3]],
        [strict.bind(receiver).bind({}, 1), [2, 3], [receiver, 1, 2]],
        [strict.bind(receiver, 1).bind({}), [2, 3], [receiver, 1, 2]],
        [Object.prototype.hasOwnProperty.bind(receiver), ["x"], true],
        [Object.prototype.hasOwnProperty.bind(receiver).bind({}), ["x"], true],
        [RegExp.prototype.test.bind(/^b+$/), ["bbb"], true],
        [RegExp.prototype.test.bind(/^b+$/), ["abc"], false],
        [String.prototype.concat.bind("a"), ["b", "c"], "abc"],
        [Function.prototype.call.bind(strict), [receiver, 3], [receiver, 3, undefined]],
        [Function.prototype.apply.bind(strict), [receiver, [3, 4]], [receiver, 3, 4]],
        [Function.prototype.call.bind(Object.prototype.hasOwnProperty), [receiver, "x"], true],
    ];
    const check = () => {
        for (const [f, args, expected] of cases) expect(invoke(f, ...args)).toEqual(expected);
    };
    jit.prepare(invoke);
    for (let i = 0; i < 5; ++i) check();
    if (!jit.isCompiled(invoke)) {
        const isCompiled = jit.compile(invoke);
        if (!jit.forcesDiscards) expect(isCompiled).toBe(jit.enabled);
    }
    check();

    expect(() => invoke(RegExp.prototype.test.bind({}), "a")).toThrow(TypeError);
    expect(() => invoke(Symbol.prototype.toString.bind(receiver).bind(Symbol()))).toThrow(TypeError);
    // The realm is the one of the caller again after a native function threw.
    expect(Object.getPrototypeOf(invoke(Array.prototype.slice.bind([1, 2]), 1))).toBe(Array.prototype);
});

test("calls of builtins bound to a receiver", () => {
    const makeCaller = () => new Function("f", "a", "const result = f(a); return result;");
    const map = new Map([["x", 1]]);
    const cases = [
        [RegExp.prototype.test.bind(/^b+$/), "bbb", true],
        [Array.prototype.slice.bind([1, 2, 3]), 1, [2, 3]],
        [Map.prototype.has.bind(map), "x", true],
        [String.prototype.indexOf.bind("hello"), "l", 2],
        [String.prototype.trim.bind(" a "), undefined, "a"],
        // Receivers of other kinds than the builtin has a short path for.
        [String.prototype.trim.bind(5), undefined, "5"],
        [Array.prototype.slice.bind({ length: 2, 1: "b" }), 1, ["b"]],
        // Bound arguments come before those of the call.
        [Array.prototype.slice.bind([1, 2, 3], 1), 2, [2]],
        [String.prototype.indexOf.bind("hello", "l"), 3, 3],
    ];
    for (const [f, argument, expected] of cases) {
        const invoke = makeCaller();
        jit.prepare(invoke);
        for (let i = 0; i < 5; ++i) expect(invoke(f, argument)).toEqual(expected);
        const isCompiled = jit.compile(invoke);
        if (!jit.forcesDiscards) expect(isCompiled).toBe(jit.enabled);
        gc();
        expect(invoke(f, argument)).toEqual(expected);
        // The same builtin with another receiver, and another function.
        expect(invoke(RegExp.prototype.test.bind(/^c+$/), "ccc")).toBeTrue();
        expect(invoke(x => x, 7)).toBe(7);
        expect(invoke(f, argument)).toEqual(expected);
    }

    const invoke = makeCaller();
    const trimsNull = String.prototype.trim.bind(null);
    jit.prepare(invoke);
    for (let i = 0; i < 5; ++i) expect(() => invoke(trimsNull)).toThrow(TypeError);
    jit.compile(invoke);
    expect(() => invoke(trimsNull)).toThrow(TypeError);
});
