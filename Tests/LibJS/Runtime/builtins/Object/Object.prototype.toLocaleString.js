describe("correct behavior", () => {
    test("length", () => {
        expect(Object.prototype.toLocaleString).toHaveLength(0);
    });

    test("basic functionality", () => {
        let o;

        o = {};
        expect(o.toString()).toBe(o.toLocaleString());

        o = { toString: () => 42 };
        expect(o.toString()).toBe(42);
    });
});

describe("errors", () => {
    test("toString that throws error", () => {
        let o = {
            toString: () => {
                throw new Error();
            },
        };
        expect(() => {
            o.toLocaleString();
        }).toThrow(Error);
    });

    test("toString that is not a function", () => {
        let o = { toString: "foo" };
        expect(() => {
            o.toLocaleString();
        }).toThrowWithMessage(TypeError, "foo is not a function");
    });
});

test("the inherited toString method and tag can change independently", () => {
    const proto = { toString: Object.prototype.toString, [Symbol.toStringTag]: "First" };
    const object = Object.create(proto);
    for (let i = 0; i < 100; ++i) expect(object.toLocaleString()).toBe("[object First]");
    proto[Symbol.toStringTag] = "Changed";
    expect(object.toLocaleString()).toBe("[object Changed]");
    proto.toString = function (...args) {
        expect(this).toBe(object);
        expect(args).toHaveLength(0);
        return 42;
    };
    expect(object.toLocaleString("en", {})).toBe(42);
    delete proto.toString;
    expect(object.toLocaleString()).toBe("[object Changed]");
    Object.setPrototypeOf(object, null);
    expect(() => Object.prototype.toLocaleString.call(object)).toThrow(TypeError);
});

test("toLocaleString invokes the value returned by a getter once", () => {
    let count = 0;
    const proto = {
        get toString() {
            ++count;
            return function () {
                return this.value;
            };
        },
    };
    const object = Object.create(proto);
    object.value = 17;
    expect(object.toLocaleString()).toBe(17);
    expect(object.toLocaleString()).toBe(17);
    expect(count).toBe(2);
});

test("toLocaleString uses the primitive receiver for both the lookup and invocation", () => {
    const descriptor = Object.getOwnPropertyDescriptor(Number.prototype, "toString");
    const convert = value => Object.prototype.toLocaleString.call(value);
    const receivers = [];
    let result;
    try {
        for (let i = 0; i < 30; ++i) convert(i);
        Object.defineProperty(Number.prototype, "toString", {
            get() {
                "use strict";
                receivers.push(this);
                return function () {
                    "use strict";
                    receivers.push(this);
                    return "converted";
                };
            },
        });
        result = convert(42);
    } finally {
        Object.defineProperty(Number.prototype, "toString", descriptor);
    }
    expect(result).toBe("converted");
    expect(receivers).toEqual([42, 42]);
});
