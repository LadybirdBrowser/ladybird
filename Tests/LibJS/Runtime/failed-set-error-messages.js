"use strict";

test("property with only a getter", () => {
    class Foo {
        get bar() {
            return 1;
        }
    }

    // NB: Some sites look for "getter" in this message to ignore the error, so its wording matters for web compatibility.
    //     https://github.com/LadybirdBrowser/ladybird/issues/15593
    expect(() => {
        new Foo().bar = 2;
    }).toThrowWithMessage(TypeError, "Cannot set property 'bar' of [object Object] which has only a getter");

    const object = {
        get [Symbol.iterator]() {
            return 1;
        },
    };
    expect(() => {
        object[Symbol.iterator] = 2;
    }).toThrowWithMessage(
        TypeError,
        "Cannot set property 'Symbol(Symbol.iterator)' of [object Object] which has only a getter"
    );
});

test("read-only property", () => {
    const object = Object.freeze({ foo: 1 });
    expect(() => {
        object.foo = 2;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'foo' of [object Object]");
    expect(() => {
        Object.create(object).foo = 2;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'foo' of [object Object]");

    const array = Object.freeze([1]);
    expect(() => {
        array[0] = 2;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property '0' of [object Array]");
    expect(() => {
        array.length = 0;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'length' of [object Array]");

    expect(() => {
        (function f() {}).name = "g";
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'name' of [object ECMAScriptFunctionObject]");
});

test("new property of a non-extensible object", () => {
    expect(() => {
        Object.preventExtensions({}).foo = 1;
    }).toThrowWithMessage(TypeError, "Cannot add property 'foo' to [object Object] which is not extensible");
    expect(() => {
        Object.preventExtensions([])[0] = 1;
    }).toThrowWithMessage(TypeError, "Cannot add property '0' to [object Array] which is not extensible");
});

test("inherited properties", () => {
    const prototype = {
        get foo() {
            return 1;
        },
    };
    expect(() => {
        Object.create(Object.create(prototype)).foo = 2;
    }).toThrowWithMessage(TypeError, "Cannot set property 'foo' of [object Object] which has only a getter");

    // NB: The object's own property is found before the proxy in its prototype chain.
    const object = Object.create(new Proxy({}, {}), { foo: { get() {} }, bar: { value: 1 } });
    expect(() => {
        object.foo = 2;
    }).toThrowWithMessage(TypeError, "Cannot set property 'foo' of [object Object] which has only a getter");
    expect(() => {
        object.bar = 2;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'bar' of [object Object]");
});

test("array with a read-only length", () => {
    const array = Object.defineProperty([1], "length", { writable: false });
    expect(() => {
        array.length = 0;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'length' of [object Array]");

    let error;
    try {
        array[1] = 2;
    } catch (e) {
        error = e;
    }
    expect(error).toBeInstanceOf(TypeError);
    expect(error.message).toBe("Cannot set property '1' of [object Array]");
    expect(array).toHaveLength(1);
});

test("receiver that is a proxy", () => {
    const calls = [];
    const proxy = new Proxy(Object.preventExtensions({}), {
        isExtensible(target) {
            calls.push("isExtensible");
            return Reflect.isExtensible(target);
        },
        defineProperty() {
            calls.push("defineProperty");
            return false;
        },
    });
    let error;
    try {
        proxy.foo = 1;
    } catch (e) {
        error = e;
    }
    expect(error).toBeInstanceOf(TypeError);
    expect(error.message).toBe("Cannot set property 'foo' of [object ProxyObject]");
    expect(calls).toEqual(["defineProperty"]);
});

test("property with a setter that the set did not find", () => {
    const setterAdder = new Proxy(
        {},
        {
            set(target, key, value, receiver) {
                Object.defineProperty(receiver, key, { set() {} });
                return false;
            },
        }
    );
    expect(() => {
        Object.create(setterAdder).foo = 1;
    }).toThrowWithMessage(
        TypeError,
        "Cannot set property 'foo' of [object Object] as the 'set' trap of a proxy returned false"
    );

    const object = {
        set foo(value) {},
        setSuperFoo() {
            super.foo = 1;
        },
    };
    let error;
    try {
        object.setSuperFoo();
    } catch (e) {
        error = e;
    }
    expect(error).toBeInstanceOf(TypeError);
    expect(error.message).toBe("Cannot set property 'foo' of [object Object]");
});

test("super property", () => {
    const createObject = (prototype, properties) =>
        Object.defineProperties(
            {
                __proto__: prototype,
                setFoo() {
                    super.foo = 1;
                },
                setComputed(key) {
                    super[key] = 1;
                },
            },
            properties
        );

    // NB: The messages name the object that the property is set on, not the one that super refers to.
    const nonExtensible = Object.preventExtensions(createObject([], {}));
    for (const set of [() => nonExtensible.setFoo(), () => nonExtensible.setComputed("foo")]) {
        expect(set).toThrowWithMessage(
            TypeError,
            "Cannot add property 'foo' to [object Object] which is not extensible"
        );
    }
    expect(() => {
        createObject([], { foo: { value: 1 } }).setFoo();
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'foo' of [object Object]");
    expect(() => {
        createObject(Object.defineProperty([], "foo", { get() {} }), {}).setFoo();
    }).toThrowWithMessage(TypeError, "Cannot set property 'foo' of [object Object] which has only a getter");
});

test("properties of the target of a proxy", () => {
    const target = {
        get foo() {
            return 1;
        },
    };
    Object.defineProperty(target, "bar", { value: 1 });
    const proxy = new Proxy(target, {});
    expect(() => {
        proxy.foo = 2;
    }).toThrowWithMessage(TypeError, "Cannot set property 'foo' of [object ProxyObject] which has only a getter");
    expect(() => {
        Object.create(proxy).bar = 2;
    }).toThrowWithMessage(TypeError, "Cannot set read-only property 'bar' of [object Object]");
});

test("naming the reason does not call proxy traps", () => {
    const calls = [];
    const handler = {
        set() {
            calls.push("set");
            return false;
        },
        getOwnPropertyDescriptor() {
            calls.push("getOwnPropertyDescriptor");
        },
        getPrototypeOf() {
            calls.push("getPrototypeOf");
            return null;
        },
    };

    const proxy = new Proxy({}, handler);
    expect(() => {
        proxy.foo = 1;
    }).toThrowWithMessage(
        TypeError,
        "Cannot set property 'foo' of [object ProxyObject] as the 'set' trap of a proxy returned false"
    );
    expect(() => {
        Object.create(proxy).foo = 1;
    }).toThrowWithMessage(
        TypeError,
        "Cannot set property 'foo' of [object Object] as the 'set' trap of a proxy returned false"
    );
    expect(calls).toEqual(["set", "set"]);
});
