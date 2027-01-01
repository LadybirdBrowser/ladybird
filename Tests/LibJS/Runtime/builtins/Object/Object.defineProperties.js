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

test("definitions on empty objects ignore inherited setters and read all fields first", () => {
    const prototype = {
        set a(value) {
            throw new Error("unexpected setter");
        },
    };
    const properties = {
        a: { value: 1 },
        ["__proto__"]: { value: 2 },
    };
    const object = Object.create(prototype, properties);
    expect(Object.getPrototypeOf(object)).toBe(prototype);
    expect(object.a).toBe(1);
    expect(object.__proto__).toBe(2);

    const target = {};
    Object.defineProperties(target, { value: { value: 3 }, b: target });
    expect(target.value).toBe(3);
    expect(target.b).toBeUndefined();
    expect(() => Object.defineProperties(Object.preventExtensions({}), properties)).toThrow(TypeError);
});

test("definitions with the same keys track changing values, attributes and prototypes", () => {
    const properties = { a: { value: 1 }, b: { writable: true }, c: { get: undefined } };
    const prototype = {};
    for (let i = 0; i < 32; ++i) {
        const get = () => i;
        properties.a.enumerable = !!(i & 1);
        properties.a.configurable = !!(i & 2);
        properties.a.writable = !!(i & 4);
        properties.b.value = i;
        properties.c.get = get;
        const proto = i & 8 ? prototype : null;
        const obj = Object.create(proto, properties);
        expect(Object.getPrototypeOf(obj)).toBe(proto);
        expect(Object.getOwnPropertyDescriptor(obj, "a")).toEqual(properties.a);
        expect(obj.b).toBe(i);
        expect(Object.getOwnPropertyDescriptor(obj, "c").get).toBe(get);
        expect(obj.c).toBe(i);
    }
});

test("defining a large number of properties keeps the descriptor map independent", () => {
    const source = {};
    for (let i = 0; i < 256; ++i) source["k" + i] = i;
    const descriptors = Object.getOwnPropertyDescriptors(source);
    const target = Object.defineProperties({}, descriptors);
    Object.defineProperty(target, "k0", { enumerable: false });
    descriptors.k1.writable = false;
    const other = Object.create(null, descriptors);
    delete descriptors.k2;
    expect(Object.keys(descriptors)[0]).toBe("k0");
    expect(Object.keys(target)[0]).toBe("k1");
    expect(target.k2).toBe(2);
    expect(Object.getOwnPropertyDescriptor(other, "k1").writable).toBeFalse();
    expect(Object.getOwnPropertyDescriptor(target, "k1").writable).toBeTrue();
    expect(other.k2).toBe(2);
    expect(Object.getPrototypeOf(other)).toBeNull();
});

test("inherited fields can turn a data descriptor into an invalid descriptor", () => {
    const prototype = { enumerable: 1, writable: true };
    const descriptor = Object.create(prototype);
    descriptor.value = 42;
    const properties = { x: descriptor };
    const initial = Object.defineProperties({}, properties);
    expect(Object.getOwnPropertyDescriptor(initial, "x")).toEqual({
        value: 42,
        enumerable: true,
        writable: true,
        configurable: false,
    });
    prototype.get = undefined;
    expect(() => Object.defineProperties({}, properties)).toThrow(TypeError);
    delete prototype.get;
    prototype.writable = 0;
    expect(Object.getOwnPropertyDescriptor(Object.create(null, properties), "x").writable).toBeFalse();
});

test("definitions with interleaved symbols and dictionary deletions preserve key order", () => {
    const first = Symbol();
    const last = Symbol();
    for (const count of [2, 256]) {
        const map = { [first]: { value: 1 } };
        for (let i = 0; i < count; ++i) map["k" + i] = { value: i, configurable: true };
        map[last] = { get: () => 2 };
        delete map.k0;
        map.k0 = { value: 0 };
        const target = Object.defineProperties({}, map);
        expect(Reflect.ownKeys(target)).toEqual(Reflect.ownKeys(map));
        expect(target[first]).toBe(1);
        expect(target[last]).toBe(2);
        expect(target["k" + (count - 1)]).toBe(count - 1);
        expect(Object.getOwnPropertyDescriptor(target, "k0").configurable).toBeFalse();
    }
});
