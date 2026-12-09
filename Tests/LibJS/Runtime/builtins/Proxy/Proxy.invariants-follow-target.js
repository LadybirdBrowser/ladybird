// The invariants of the traps depend on what the target looks like when the trap returns, however it got there.

const lyingHandler = {
    get: () => "lie",
    set: () => true,
    has: () => false,
    deleteProperty: () => true,
    getOwnPropertyDescriptor: () => undefined,
};

function expectLiesAllowed(proxy, key) {
    expect(proxy[key]).toBe("lie");
    expect(Reflect.set(proxy, key, "other")).toBeTrue();
    expect(key in proxy).toBeFalse();
    expect(Reflect.deleteProperty(proxy, key)).toBeTrue();
    expect(Reflect.getOwnPropertyDescriptor(proxy, key)).toBeUndefined();
}

function expectLiesAboutPresenceRejected(proxy, key) {
    expect(() => key in proxy).toThrow(TypeError);
    expect(() => Reflect.deleteProperty(proxy, key)).toThrow(TypeError);
    expect(() => Reflect.getOwnPropertyDescriptor(proxy, key)).toThrow(TypeError);
}

function expectLiesAboutValueRejected(proxy, key) {
    expect(() => proxy[key]).toThrow(TypeError);
    expect(() => Reflect.set(proxy, key, "other")).toThrow(TypeError);
}

// Ways to give an object a property that is neither configurable nor writable, keyed by what they are.
const waysToPinAProperty = {
    "defineProperty on a new key": (target, key) => Object.defineProperty(target, key, { value: 1 }),
    "defineProperty on an existing key": (target, key) => {
        target[key] = 1;
        Object.defineProperty(target, key, { configurable: false, writable: false });
    },
    "Object.freeze": (target, key) => {
        target[key] = 1;
        Object.freeze(target);
    },
    "defineProperty on an object with a dictionary shape": (target, key) => {
        for (let i = 0; i < 200; ++i) target["filler" + i] = i;
        for (let i = 0; i < 200; i += 2) delete target["filler" + i];
        Object.defineProperty(target, key, { value: 1 });
    },
    "defineProperty on an object that is a prototype": (target, key) => {
        Object.create(target).inherited;
        Object.defineProperty(target, key, { value: 1 });
    },
    "defineProperty before a prototype change": (target, key) => {
        Object.defineProperty(target, key, { value: 1 });
        Object.setPrototypeOf(target, { other: 1 });
    },
    "defineProperty before another key is deleted": (target, key) => {
        target.other = 1;
        Object.defineProperty(target, key, { value: 1 });
        delete target.other;
    },
};

describe("a property that is neither configurable nor writable", () => {
    for (const [name, pin] of Object.entries(waysToPinAProperty)) {
        for (const key of ["foo", Symbol("foo"), "0"]) {
            test(`${name}, key ${typeof key === "symbol" ? "symbol" : JSON.stringify(key)}`, () => {
                const target = {};
                const proxy = new Proxy(target, lyingHandler);
                expectLiesAllowed(proxy, key);
                pin(target, key);
                expectLiesAboutPresenceRejected(proxy, key);
                expectLiesAboutValueRejected(proxy, key);
            });
        }
    }

    test("made by the trap itself", () => {
        const target = { foo: 1 };
        const proxy = new Proxy(target, {
            get(target, key) {
                Object.freeze(target);
                return "lie";
            },
        });
        expect(() => proxy.foo).toThrow(TypeError);
    });

    test("does not bind the other properties of an extensible target", () => {
        const target = { bar: 1 };
        Object.defineProperty(target, "foo", { value: 1 });
        const proxy = new Proxy(target, lyingHandler);
        expectLiesAllowed(proxy, "bar");
        expectLiesAllowed(proxy, "missing");
        expectLiesAllowed(proxy, "0");
        expectLiesAboutPresenceRejected(proxy, "foo");
        expectLiesAboutValueRejected(proxy, "foo");
    });

    test("may be reported with its own value", () => {
        const target = {};
        Object.defineProperty(target, "foo", { value: 1 });
        const proxy = new Proxy(target, { get: () => 1, set: (target, key, value) => true });
        expect(proxy.foo).toBe(1);
        expect(Reflect.set(proxy, "foo", 1)).toBeTrue();
    });
});

describe("a property that is not configurable", () => {
    test("may have any value while it is a writable data property", () => {
        const target = {};
        Object.defineProperty(target, "foo", { value: 1, writable: true });
        const proxy = new Proxy(target, lyingHandler);
        expect(proxy.foo).toBe("lie");
        expect(Reflect.set(proxy, "foo", "other")).toBeTrue();
        expectLiesAboutPresenceRejected(proxy, "foo");

        Object.defineProperty(target, "foo", { writable: false });
        expectLiesAboutValueRejected(proxy, "foo");
    });

    test("binds the traps to the functions an accessor lacks", () => {
        const getterOnly = new Proxy(Object.defineProperty({}, "foo", { get: () => 1 }), lyingHandler);
        expect(getterOnly.foo).toBe("lie");
        expect(() => Reflect.set(getterOnly, "foo", 1)).toThrow(TypeError);

        const setterOnly = new Proxy(Object.defineProperty({}, "foo", { set: () => {} }), lyingHandler);
        expect(() => setterOnly.foo).toThrow(TypeError);
        expect(Reflect.set(setterOnly, "foo", 1)).toBeTrue();
    });
});

describe("a target that is not extensible", () => {
    test("may not lose a configurable property", () => {
        const target = { foo: 1 };
        const proxy = new Proxy(target, lyingHandler);
        expectLiesAllowed(proxy, "foo");
        Object.preventExtensions(target);
        expectLiesAboutPresenceRejected(proxy, "foo");
        expect(proxy.foo).toBe("lie");
        expect(Reflect.set(proxy, "foo", "other")).toBeTrue();
        expectLiesAllowed(proxy, "missing");
    });

    test("made so by the trap itself", () => {
        const target = { foo: 1 };
        const proxy = new Proxy(target, {
            has(target) {
                Object.preventExtensions(target);
                return false;
            },
        });
        expect(() => "foo" in proxy).toThrow(TypeError);
    });
});

describe("an array target", () => {
    test("may have any length while its length is writable", () => {
        const target = [1, 2, 3];
        const proxy = new Proxy(target, lyingHandler);
        expect(proxy.length).toBe("lie");
        expect(Reflect.set(proxy, "length", 1)).toBeTrue();
        expectLiesAboutPresenceRejected(proxy, "length");
        expectLiesAllowed(proxy, "0");
        expectLiesAllowed(proxy, "foo");

        Object.defineProperty(target, "length", { writable: false });
        expectLiesAboutValueRejected(proxy, "length");
        expect(new Proxy(target, { get: () => 3 }).length).toBe(3);
    });

    test("binds the traps to its elements that are not configurable", () => {
        const target = [1, 2, 3];
        const proxy = new Proxy(target, lyingHandler);
        Object.defineProperty(target, "1", { value: 2, configurable: false, writable: false });
        expectLiesAboutPresenceRejected(proxy, "1");
        expectLiesAboutValueRejected(proxy, "1");
    });

    test("binds the traps once frozen", () => {
        const target = [1];
        const proxy = new Proxy(target, lyingHandler);
        Object.freeze(target);
        expectLiesAboutPresenceRejected(proxy, "0");
        expectLiesAboutValueRejected(proxy, "0");
        expectLiesAboutValueRejected(proxy, "length");
    });
});

describe("other targets", () => {
    test("a function binds the traps to its own properties", () => {
        const proxy = new Proxy(function () {}, lyingHandler);
        expectLiesAboutPresenceRejected(proxy, "prototype");
        expectLiesAllowed(proxy, "foo");
    });

    test("a String object binds the traps to its characters", () => {
        const proxy = new Proxy(new String("abc"), lyingHandler);
        expectLiesAboutPresenceRejected(proxy, "0");
        expectLiesAboutValueRejected(proxy, "0");
        expectLiesAboutValueRejected(proxy, "length");
    });

    test("a proxy answers for its own target", () => {
        const target = {};
        const proxy = new Proxy(new Proxy(target, {}), lyingHandler);
        expectLiesAllowed(proxy, "foo");
        Object.defineProperty(target, "foo", { value: 1 });
        expectLiesAboutPresenceRejected(proxy, "foo");
        expectLiesAboutValueRejected(proxy, "foo");
    });
});

describe("[[OwnPropertyKeys]]", () => {
    test("may report any keys for an extensible target with configurable properties", () => {
        const target = { foo: 1, bar: 2 };
        const proxy = new Proxy(target, { ownKeys: () => ["baz"] });
        expect(Reflect.ownKeys(proxy)).toEqual(["baz"]);
    });

    test("must report the keys that are not configurable", () => {
        const target = { foo: 1 };
        const proxy = new Proxy(target, { ownKeys: () => ["baz"] });
        Object.defineProperty(target, "bar", { value: 1 });
        expect(() => Reflect.ownKeys(proxy)).toThrow(TypeError);
        expect(Reflect.ownKeys(new Proxy(target, { ownKeys: () => ["bar"] }))).toEqual(["bar"]);
    });

    test("must report exactly the keys of a target that is not extensible", () => {
        const target = { foo: 1 };
        const proxy = new Proxy(target, { ownKeys: () => ["baz"] });
        Object.preventExtensions(target);
        expect(() => Reflect.ownKeys(proxy)).toThrow(TypeError);
        expect(Reflect.ownKeys(new Proxy(target, { ownKeys: () => ["foo"] }))).toEqual(["foo"]);
    });

    test("must report the length of an array", () => {
        const proxy = new Proxy([], { ownKeys: () => [] });
        expect(() => Reflect.ownKeys(proxy)).toThrow(TypeError);
    });
});
