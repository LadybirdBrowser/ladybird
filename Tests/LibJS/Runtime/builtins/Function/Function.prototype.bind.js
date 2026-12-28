describe("basic behavior", () => {
    test("basic binding", () => {
        expect(Function.prototype.bind).toHaveLength(1);

        var charAt = String.prototype.charAt.bind("bar");
        expect(charAt(0) + charAt(1) + charAt(2)).toBe("bar");

        function getB() {
            return this.toUpperCase().charAt(0);
        }
        expect(getB.bind("bar")()).toBe("B");
    });

    test("bound functions work with array functions", () => {
        var Make3 = Number.bind(null, 3);
        expect([55].map(Make3)[0]).toBe(3);

        var MakeTrue = Boolean.bind(null, true);

        expect([1, 2, 3].filter(MakeTrue)).toHaveLength(3);
        expect(
            [1, 2, 3].reduce(
                function (acc, x) {
                    return acc + x;
                }.bind(null, 4, 5)
            )
        ).toBe(9);
        expect(
            [1, 2, 3].reduce(
                function (acc, x) {
                    return acc + x + this;
                }.bind(3)
            )
        ).toBe(12);
    });

    test("name has 'bound' prefix", () => {
        function foo() {}
        const boundFoo = foo.bind(123);
        expect(foo.name).toBe("foo");
        expect(boundFoo.name).toBe("bound foo");
    });

    test("prototype is inherited from target function", () => {
        function foo() {}
        Object.setPrototypeOf(foo, Array.prototype);
        const boundFoo = Function.prototype.bind.call(foo, 123);
        expect(Object.getPrototypeOf(boundFoo)).toBe(Array.prototype);
    });
});

describe("bound function arguments", () => {
    function sum(a, b, c) {
        return a + b + c;
    }
    var boundSum = sum.bind(null, 10, 5);

    test("arguments are bound to the function", () => {
        expect(boundSum()).toBeNaN();
        expect(boundSum(5)).toBe(20);
        expect(boundSum(5, 6, 7)).toBe(20);
    });

    test("arguments are appended to a BoundFunction's bound arguments", () => {
        expect(boundSum.bind(null, 5)()).toBe(20);
    });

    test("binding a constructor's arguments", () => {
        var Make5 = Number.bind(null, 5);
        expect(Make5()).toBe(5);
        expect(new Make5().valueOf()).toBe(5);
    });

    test("length property", () => {
        expect(sum).toHaveLength(3);
        expect(boundSum).toHaveLength(1);
        expect(boundSum.bind(null, 5)).toHaveLength(0);
        expect(boundSum.bind(null, 5, 6, 7, 8)).toHaveLength(0);
    });
});

describe("bound function |this|", () => {
    function identity() {
        return this;
    }

    test("captures global object as |this| if |this| is null or undefined", () => {
        expect(identity.bind()()).toBe(globalThis);
        expect(identity.bind(null)()).toBe(globalThis);
        expect(identity.bind(undefined)()).toBe(globalThis);

        function Foo() {
            expect(identity.bind()()).toBe(globalThis);
            expect(identity.bind(this)()).toBe(this);
        }
        new Foo();
    });

    test("does not capture global object as |this| if |this| is null or undefined in strict mode", () => {
        "use strict";

        function strictIdentity() {
            return this;
        }

        expect(strictIdentity.bind()()).toBeUndefined();
        expect(strictIdentity.bind(null)()).toBeNull();
        expect(strictIdentity.bind(undefined)()).toBeUndefined();
    });

    test("primitive |this| values are converted to objects", () => {
        expect(identity.bind("foo")()).toBeInstanceOf(String);
        expect(identity.bind(123)()).toBeInstanceOf(Number);
        expect(identity.bind(true)()).toBeInstanceOf(Boolean);
    });

    test("bound functions retain |this| values passed to them", () => {
        var obj = { foo: "bar" };
        expect(identity.bind(obj)()).toBe(obj);
    });

    test("bound |this| cannot be changed after being set", () => {
        expect(identity.bind("foo").bind(123)()).toBeInstanceOf(String);
    });

    test("arrow functions cannot be bound", () => {
        expect((() => this).bind("foo")()).toBe(globalThis);
    });

    test("length of original function is used for bound function", () => {
        [0, 1, 2147483647, 2147483648, 2147483649].forEach(value => {
            function emptyFunction() {}

            Object.defineProperty(emptyFunction, "length", { value });

            expect(emptyFunction.bind().length).toBe(value);
            expect(emptyFunction.bind(null).length).toBe(value);
            expect(emptyFunction.bind(null, 0).length).toBe(Math.max(0, value - 1));
            expect(emptyFunction.bind(null, 0, 1, 2).length).toBe(Math.max(0, value - 3));
        });
    });
});

describe("bound function constructors", () => {
    function Bar() {
        this.x = 3;
        this.y = 4;
    }

    Bar.prototype.baz = "baz";
    var BoundBar = Bar.bind({ u: 5, v: 6 });
    var bar = new BoundBar();

    test("bound |this| value does not affect constructor", () => {
        expect(bar.x).toBe(3);
        expect(bar.y).toBe(4);
        expect(typeof bar.u).toBe("undefined");
        expect(typeof bar.v).toBe("undefined");
    });

    test("bound functions retain original prototype", () => {
        expect(bar.baz).toBe("baz");
    });

    test("bound functions do not have a prototype property", () => {
        expect(BoundBar).not.toHaveProperty("prototype");
    });

    test("bound subclassed functions retain subclass instances", () => {
        class Subclass extends Function {}

        const sub = new Subclass("x", "return this.base + x");
        const bound = sub.bind({ base: 3 }, 4);

        expect(bound).toBeInstanceOf(Subclass);
        expect(bound()).toBe(7);
    });

    test("bound function super calls preserve new.target", () => {
        function Target() {}

        const bound = Target.bind(undefined, 1, 2, 3);
        bound.prototype = {};

        class Subclass extends bound {}
        expect(Object.getPrototypeOf(new Subclass())).toBe(Subclass.prototype);
    });
});

describe("errors", () => {
    test("does not accept non-function values", () => {
        expect(() => {
            Function.prototype.bind.call("foo");
        }).toThrowWithMessage(TypeError, "foo is not a function");
    });
});

describe("length and name of bound functions", () => {
    test("own properties in definition order with their attributes", () => {
        function f(a, b, c) {}
        const bound = f.bind(null, 1);
        expect(Object.getOwnPropertyNames(bound)).toEqual(["length", "name"]);
        expect(Object.getOwnPropertyDescriptor(bound, "length")).toEqual({
            value: 2,
            writable: false,
            enumerable: false,
            configurable: true,
        });
        expect(Object.getOwnPropertyDescriptor(bound, "name")).toEqual({
            value: "bound f",
            writable: false,
            enumerable: false,
            configurable: true,
        });
        expect(bound.bind().name).toBe("bound bound f");
    });

    test("accessors and missing properties of the target", () => {
        function f(a) {}
        const calls = [];
        Object.defineProperty(f, "length", {
            get() {
                calls.push("length");
                return 5;
            },
        });
        Object.defineProperty(f, "name", {
            get() {
                calls.push("name");
                return 42;
            },
        });
        const bound = f.bind(null, 1, 2);
        expect(calls).toEqual(["length", "name"]);
        expect(bound.length).toBe(3);
        expect(bound.name).toBe("bound ");

        function g() {}
        delete g.length;
        delete g.name;
        expect(g.bind().length).toBe(0);
        expect(g.bind().name).toBe("bound ");

        function h() {}
        Object.defineProperty(h, "length", { value: Infinity });
        Object.defineProperty(h, "name", { value: "été" });
        expect(h.bind().length).toBe(Infinity);
        expect(h.bind().name).toBe("bound été");
    });

    test("length and name of targets that did not look at them yet", () => {
        function f(a, b) {}
        const bound = f.bind();
        expect(bound.length).toBe(2);
        expect(bound.name).toBe("bound f");
        expect(Object.getOwnPropertyNames(f)).toEqual(["length", "name", "prototype"]);
        expect(Object.getOwnPropertyDescriptor(f, "name")).toEqual({
            value: "f",
            writable: false,
            enumerable: false,
            configurable: true,
        });

        const arrow = (a, b, c) => a;
        expect(arrow.bind(null, 1).length).toBe(2);
        expect(arrow.bind(null, 1).name).toBe("bound arrow");
        expect(function () {}.bind().name).toBe("bound ");
        expect(async function* generator(a) {}.bind().name).toBe("bound generator");
        expect(Object.getOwnPropertyDescriptor({ get x() {} }, "x").get.bind().name).toBe("bound get x");

        class WithMethod {
            static name() {}
        }
        expect(WithMethod.bind().name).toBe("bound ");
        class WithField {
            static name = "field";
        }
        expect(WithField.bind().name).toBe("bound field");
        class Empty {}
        expect(Empty.bind().name).toBe("bound Empty");
        expect(Empty.bind().length).toBe(0);
    });

    test("length and name of targets that deleted or redefined them before looking at them", () => {
        function deleted(a, b) {}
        delete deleted.name;
        delete deleted.length;
        expect(deleted.bind().name).toBe("bound ");
        expect(deleted.bind().length).toBe(0);
        expect(Object.getOwnPropertyNames(deleted)).toEqual(["prototype"]);

        function redefined(a, b) {}
        Object.defineProperty(redefined, "name", { value: "other" });
        Object.defineProperty(redefined, "length", { value: 5 });
        expect(redefined.bind(null, 1).name).toBe("bound other");
        expect(redefined.bind(null, 1).length).toBe(4);
    });

    test("length and name of targets that read or changed them", () => {
        function read(a) {}
        expect(read.name).toBe("read");
        expect(read.bind().name).toBe("bound read");
        expect(read.bind().length).toBe(1);

        function renamed(a, b) {}
        Object.defineProperty(renamed, "name", { value: "other" });
        Object.defineProperty(renamed, "length", { value: 1.5 });
        expect(renamed.bind().name).toBe("bound other");
        expect(renamed.bind().length).toBe(1);

        const frozen = Object.freeze(function frozen(a, b, c) {});
        expect(frozen.bind(null, 1).name).toBe("bound frozen");
        expect(frozen.bind(null, 1).length).toBe(2);

        function ñameThatIsLongerThanThirtyTwoCharacters() {}
        expect(ñameThatIsLongerThanThirtyTwoCharacters.bind().name).toBe(
            "bound ñameThatIsLongerThanThirtyTwoCharacters"
        );
    });

    test("targets with another prototype or behind a proxy", () => {
        function f(a, b) {}
        const prototype = function () {};
        Object.setPrototypeOf(f, prototype);
        const bound = f.bind();
        expect(Object.getPrototypeOf(bound)).toBe(prototype);
        expect(bound.length).toBe(2);
        expect(bound.name).toBe("bound f");

        const proxy = new Proxy(f, {});
        expect(proxy.bind().name).toBe("bound f");
        expect(proxy.bind(null, 1).length).toBe(1);

        expect(Math.max.bind().name).toBe("bound max");
        expect(Math.max.bind().length).toBe(2);
    });

    test("length and name of functions bound by compiled code", () => {
        const bindOften = (target, ...args) => {
            let bound;
            for (let i = 0; i < 300; ++i) bound = target.bind(null, ...args);
            const { length, name } = bound;
            expect(Reflect.ownKeys(bound)).toEqual(["length", "name"]);
            expect(Object.getPrototypeOf(bound)).toBe(Object.getPrototypeOf(target));
            return [length, name];
        };
        const withLength = value => Object.defineProperty(function target() {}, "length", { value });

        expect(bindOften(function target(a, b) {})).toEqual([2, "bound target"]);
        expect(bindOften(function target(a, b) {}, 1, 2, 3)).toEqual([0, "bound target"]);
        expect(bindOften(async function target(a, b) {}, 1)).toEqual([1, "bound target"]);
        expect(bindOften(function* target(a, b) {}, 1)).toEqual([1, "bound target"]);
        expect(bindOften(Array.prototype.push)).toEqual([1, "bound push"]);
        expect(bindOften(withLength(-5))).toEqual([0, "bound target"]);
        expect(bindOften(withLength(3.7), 1)).toEqual([2, "bound target"]);
        expect(bindOften(withLength(Infinity), 1)).toEqual([Infinity, "bound target"]);
        expect(bindOften(withLength(-Infinity))).toEqual([0, "bound target"]);
        expect(bindOften(withLength(2147483648), 1)).toEqual([2147483647, "bound target"]);
        expect(bindOften(withLength("7"))).toEqual([0, "bound target"]);
    });

    test("a very deep chain of bound functions does not overflow the stack", () => {
        let f = function (...args) {
            return new.target ? { args } : args.length;
        };
        for (let i = 0; i < 300_000; ++i) {
            f = f.bind();
            // Keeps each bind from copying an ever longer "bound bound ..." name.
            Object.defineProperty(f, "name", { value: "" });
        }

        // instanceof recurses through the chain, which may or may not fit on the stack.
        try {
            expect({} instanceof f).toBeFalse();
        } catch (error) {
            expect(error).toBeInstanceOf(InternalError);
        }
        expect(f(1, 2)).toBe(2);
        expect(new f(1, 2).args).toEqual([1, 2]);
    });
});

test("bind preserves arguments across a proxy's getPrototypeOf trap", () => {
    const target = new Proxy((...args) => args, {
        getPrototypeOf() {
            gc();
            return Function.prototype;
        },
    });
    for (const length of [0, 1, 16, 17, 40]) {
        const args = Array.from({ length }, (_, i) => ({ i }));
        const bound = target.bind(null, ...args);
        gc();
        expect(bound("last")).toEqual([...args, "last"]);
    }
});

test("bound arguments live as long as the bound function", () => {
    function list(...args) {
        return args.map(arg => arg.value ?? arg);
    }
    const bound = [];
    for (let count = 0; count < 5; ++count) {
        bound.push(list.bind(null, ...Array.from({ length: count }, (_, index) => ({ value: `${count}-${index}` }))));
    }
    bound.push(bound[1].bind(null, { value: "outer" }), bound[2].bind(null, { value: "outer" }));
    for (let round = 0; round < 3; ++round) {
        gc();
        expect(bound[0]("x")).toEqual(["x"]);
        expect(bound[1]()).toEqual(["1-0"]);
        expect(bound[1]("x", "y")).toEqual(["1-0", "x", "y"]);
        expect(bound[2]("x")).toEqual(["2-0", "2-1", "x"]);
        expect(bound[4]("x")).toEqual(["4-0", "4-1", "4-2", "4-3", "x"]);
        expect(bound[5]("x")).toEqual(["1-0", "outer", "x"]);
        expect(bound[6]("x")).toEqual(["2-0", "2-1", "outer", "x"]);
    }
});

test("undefined counts as a bound argument", () => {
    function count() {
        return arguments.length;
    }
    expect(count.bind(null)()).toBe(0);
    expect(count.bind(null, undefined)()).toBe(1);
    expect(count.bind(null, undefined, undefined)()).toBe(2);
});
