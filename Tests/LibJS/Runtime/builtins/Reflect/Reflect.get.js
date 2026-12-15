test("length is 2", () => {
    expect(Reflect.get).toHaveLength(2);
});

describe("errors", () => {
    test("target must be an object", () => {
        [null, undefined, "foo", 123, NaN, Infinity].forEach(value => {
            expect(() => {
                Reflect.get(value);
            }).toThrowWithMessage(TypeError, `${value} is not an object`);
        });
    });
});

describe("normal behavior", () => {
    test("regular object", () => {
        expect(Reflect.get({})).toBeUndefined();
        expect(Reflect.get({ undefined: 1 })).toBe(1);
        expect(Reflect.get({ foo: 1 })).toBeUndefined();
        expect(Reflect.get({ foo: 1 }, "foo")).toBe(1);
    });

    test("array", () => {
        expect(Reflect.get([])).toBeUndefined();
        expect(Reflect.get([1, 2, 3])).toBeUndefined();
        expect(Reflect.get([1, 2, 3], "0")).toBe(1);
        expect(Reflect.get([1, 2, 3], 0)).toBe(1);
        expect(Reflect.get([1, 2, 3], 1)).toBe(2);
        expect(Reflect.get([1, 2, 3], 2)).toBe(3);
        expect(Reflect.get([1, 2, 3], 4)).toBeUndefined();
    });

    test("string object", () => {
        expect(Reflect.get(new String())).toBeUndefined();
        expect(Reflect.get(new String(), 0)).toBeUndefined();
        expect(Reflect.get(new String("foo"), "0")).toBe("f");
        expect(Reflect.get(new String("foo"), 0)).toBe("f");
        expect(Reflect.get(new String("foo"), 1)).toBe("o");
        expect(Reflect.get(new String("foo"), 2)).toBe("o");
        expect(Reflect.get(new String("foo"), 3)).toBeUndefined();
    });

    test("getter function", () => {
        const foo = {
            get prop() {
                this.getPropCalled = true;
            },
        };
        const bar = {};
        Object.setPrototypeOf(bar, foo);

        expect(foo.getPropCalled).toBeUndefined();
        expect(bar.getPropCalled).toBeUndefined();

        Reflect.get(bar, "prop");
        expect(foo.getPropCalled).toBeUndefined();
        expect(bar.getPropCalled).toBeTrue();

        Reflect.get(bar, "prop", foo);
        expect(foo.getPropCalled).toBeTrue();
        expect(bar.getPropCalled).toBeTrue();
    });

    test("native getter function", () => {
        const typedArray = new Uint8Array(3);
        expect(Reflect.get(Uint8Array.prototype, "length", typedArray)).toBe(3);
    });
});

test("Reflect.get caches the target slot and preserves the receiver", () => {
    const prototype = {};
    const target = Object.create(prototype);
    const receiver = { value: 42 };
    const proxy = new Proxy(target, { get: Reflect.get });
    for (let i = 0; i < 10; ++i) expect(proxy.missing).toBeUndefined();

    let calls = 0;
    Object.defineProperty(prototype, "missing", {
        configurable: true,
        get() {
            "use strict";
            ++calls;
            return this;
        },
    });
    for (let i = 0; i < 10; ++i) {
        expect(proxy.missing).toBe(proxy);
        expect(Reflect.get(target, "missing", receiver)).toBe(receiver);
        expect(Reflect.get(target, "missing", undefined)).toBeUndefined();
        expect(Reflect.get(target, "missing")).toBe(target);
    }
    expect(calls).toBe(40);
    Object.defineProperty(target, "missing", { value: 1, configurable: true });
    expect(proxy.missing).toBe(1);
    delete target.missing;
    expect(proxy.missing).toBe(proxy);
    delete prototype.missing;
    expect(proxy.missing).toBeUndefined();
});

test("Reflect.get skips inherited numeric properties on typed arrays", () => {
    class View extends Uint8Array {}
    Object.defineProperty(View.prototype, "-1", { value: 123 });
    const ordinary = Object.create(View.prototype);
    const array = new View(0);
    const inherited = Reflect.get(ordinary, "-1");
    const intercepted = Reflect.get(array, "-1");
    expect(inherited).toBe(123);
    expect(intercepted).toBeUndefined();
});

test("walking ordinary prototypes preserves the receiver at a proxy", () => {
    const receiver = {};
    const calls = [];
    const proxy = new Proxy(
        {
            get value() {
                return this;
            },
        },
        {
            get(target, key, actualReceiver) {
                calls.push([key, actualReceiver]);
                return Reflect.get(target, key, actualReceiver);
            },
        }
    );
    const holder = Object.create(proxy);
    const object = Object.create(Object.create(holder));
    function read() {
        return Reflect.get(object, "value", receiver);
    }
    for (let i = 0; i < 10; ++i) {
        expect(read()).toBe(receiver);
        expect(calls[i][0]).toBe("value");
        expect(calls[i][1]).toBe(receiver);
    }
    Object.defineProperty(holder, "value", { value: 1, configurable: true });
    expect(read()).toBe(1);
    expect(calls).toHaveLength(10);
    delete holder.value;
    expect(read()).toBe(receiver);
    expect(calls).toHaveLength(11);
});

test("reading indexed data respects holes, accessors and the receiver", () => {
    const receiver = {};
    for (const object of [[], {}]) {
        const prototype = Object.create(Object.getPrototypeOf(object));
        Object.defineProperty(prototype, 3, {
            get() {
                return this;
            },
        });
        Object.setPrototypeOf(object, prototype);
        expect(Reflect.get(object, 3, receiver)).toBe(receiver);
        Object.defineProperty(object, 3, { value: undefined, configurable: true });
        expect(Reflect.get(object, 3, receiver)).toBeUndefined();
        Object.defineProperty(object, 1234567, { value: receiver });
        expect(Reflect.get(object, 1234567)).toBe(receiver);
        delete object[3];
        expect(Reflect.get(object, 3, receiver)).toBe(receiver);
        Object.defineProperty(object, 3, {
            get() {
                return this;
            },
        });
        expect(Reflect.get(object, 3, receiver)).toBe(receiver);
    }
});

test("mapped arguments and exotic indexed reads", () => {
    const readArgument = Function("a", "a = 42; return Reflect.get(arguments, 0);");
    expect(readArgument(1)).toBe(42);
    expect(Reflect.get(Object("hello"), 2)).toBe("l");
    expect(Reflect.get(new Uint8Array([9]), 0)).toBe(9);
    const proxy = new Proxy([42], {
        get(target, key, receiver) {
            return receiver;
        },
    });
    const receiver = {};
    expect(Reflect.get(proxy, 0, receiver)).toBe(receiver);
});
