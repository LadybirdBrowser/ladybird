test("length is 2", () => {
    expect(Object.defineProperties).toHaveLength(2);
});

describe("errors", () => {
    test("non-object argument", () => {
        expect(() => Object.defineProperties(42, {})).toThrowWithMessage(TypeError, "Object argument is not an object");
    });
});

describe("normal behavior", () => {
    test("returns given object", () => {
        const o = {};
        expect(Object.defineProperties(o, {})).toBe(o);
    });

    test("defines given properties on object", () => {
        const properties = {
            foo: {
                writable: true,
                configurable: true,
                value: "foo",
            },
            bar: {
                enumerable: true,
                value: "bar",
            },
            baz: {
                get() {},
                set() {},
            },
        };
        const o = Object.defineProperties({}, properties);
        expect(Object.getOwnPropertyNames(o)).toEqual(["foo", "bar", "baz"]);
        expect(Object.getOwnPropertyDescriptor(o, "foo")).toEqual({
            value: "foo",
            writable: true,
            enumerable: false,
            configurable: true,
        });
        expect(Object.getOwnPropertyDescriptor(o, "bar")).toEqual({
            value: "bar",
            writable: false,
            enumerable: true,
            configurable: false,
        });
        expect(Object.getOwnPropertyDescriptor(o, "baz")).toEqual({
            get: properties.baz.get,
            set: properties.baz.set,
            enumerable: false,
            configurable: false,
        });
    });

    test("maps numeric string key 0 to array index 0", () => {
        var arr = [0];
        // prettier-ignore
        Object.defineProperties(arr, { "0": { value: 12 } });
        expect(arr[0]).toBe(12);
    });
});

test("definitions use a full snapshot in index, string, symbol order", () => {
    const keys = [];
    const sym = Symbol();
    const properties = {
        [sym]: { value: 1 },
        a: { value: 2 },
        5: { value: 3 },
        b: { value: 4 },
        0: { value: 5 },
    };
    Object.defineProperty(properties, "hidden", { value: 7 });
    const target = new Proxy(
        {},
        {
            defineProperty(target, key, descriptor) {
                keys.push(key);
                properties[sym].value = 42;
                delete properties.a;
                return Reflect.defineProperty(target, key, descriptor);
            },
        }
    );
    expect(Object.defineProperties(target, properties)).toBe(target);
    expect(keys).toEqual(["0", "5", "a", "b", sym]);
    expect(target[sym]).toBe(1);
    expect(target.a).toBe(2);
});

test("a field getter can change later descriptors before any definition", () => {
    const target = {};
    let calls = 0;
    const properties = {
        a: { value: 1 },
        b: {
            get value() {
                ++calls;
                expect(Object.hasOwn(target, "a")).toBeFalse();
                properties.c = { get: 42 };
                return 2;
            },
        },
        c: { value: 3 },
    };
    expect(() => Object.defineProperties(target, properties)).toThrow(TypeError);
    expect(calls).toBe(1);
    expect(Reflect.ownKeys(target)).toEqual([]);
});

test("properties may be the target or describe themselves", () => {
    const target = { x: { value: 1 }, y: { value: 2 } };
    Object.defineProperties(target, target);
    expect(target).toEqual({ x: 1, y: 2 });
    const properties = { first: { value: 1 }, second: target };
    Object.defineProperties(target, properties);
    expect(Object.hasOwn(target, "second")).toBeTrue();
    expect(target.second).toBeUndefined();
});
