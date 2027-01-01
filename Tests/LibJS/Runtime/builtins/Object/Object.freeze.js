test("length is 1", () => {
    expect(Object.freeze).toHaveLength(1);
});

describe("normal behavior", () => {
    test("returns given argument", () => {
        const o = {};
        expect(Object.freeze(42)).toBe(42);
        expect(Object.freeze("foobar")).toBe("foobar");
        expect(Object.freeze(o)).toBe(o);
    });

    test("prevents addition of new properties", () => {
        const o = {};
        expect(o.foo).toBeUndefined();
        Object.freeze(o);
        o.foo = "bar";
        expect(o.foo).toBeUndefined();
    });

    test("prevents deletion of existing properties", () => {
        const o = { foo: "bar" };
        expect(o.foo).toBe("bar");
        Object.freeze(o);
        delete o.foo;
        expect(o.foo).toBe("bar");
    });

    test("prevents changing attributes of existing properties", () => {
        const o = { foo: "bar" };
        Object.freeze(o);
        expect(Object.defineProperty(o, "foo", {})).toBe(o);
        expect(Object.defineProperty(o, "foo", { configurable: false })).toBe(o);
        expect(() => {
            Object.defineProperty(o, "foo", { configurable: true });
        }).toThrowWithMessage(TypeError, "Object's [[DefineOwnProperty]] method returned false");
    });

    test("prevents changing value of existing properties", () => {
        const o = { foo: "bar" };
        expect(o.foo).toBe("bar");
        Object.freeze(o);
        o.foo = "baz";
        expect(o.foo).toBe("bar");
    });

    // #6469
    test("works with indexed properties", () => {
        const a = ["foo"];
        expect(a[0]).toBe("foo");
        Object.freeze(a);
        a[0] = "bar";
        expect(a[0]).toBe("foo");
    });

    test("works with properties that are already non-configurable", () => {
        const o = {};
        Object.defineProperty(o, "foo", {
            value: "bar",
            configurable: false,
            writable: true,
            enumerable: true,
        });
        expect(o.foo).toBe("bar");
        Object.freeze(o);
        o.foo = "baz";
        expect(o.foo).toBe("bar");
    });
});

test("does not override frozen function name", () => {
    const func = Object.freeze(function () {
        return 12;
    });
    const obj = Object.freeze({ name: func });
    expect(obj.name()).toBe(12);
});

test("freeze with huge number of properties doesn't crash", () => {
    const o = {};
    for (let i = 0; i < 50_000; ++i) {
        o["prop" + i] = 1;
    }
    Object.freeze(o);
});

test("freeze with TypedArray", () => {
    const TYPED_ARRAYS = [
        Uint8Array,
        Uint8ClampedArray,
        Uint16Array,
        Uint32Array,
        Int8Array,
        Int16Array,
        Int32Array,
        Float16Array,
        Float32Array,
        Float64Array,
    ];

    const buffer = new ArrayBuffer(5, { maxByteLength: 10 });

    TYPED_ARRAYS.forEach(T => {
        const typedArray = new T(buffer, 0, 0);

        expect(() => {
            Object.freeze(typedArray);
        }).toThrowWithMessage(TypeError, "Could not freeze object");
    });
});

test("objects of the same shape frozen one after another", () => {
    const make = i => ({ a: i, b: "b", [Symbol.iterator]: null });
    for (let i = 0; i < 5; ++i) {
        const object = Object.freeze(make(i));
        expect(Object.isFrozen(object)).toBeTrue();
        expect(Object.isExtensible(object)).toBeFalse();
        object.a = 42;
        expect(object.a).toBe(i);
        expect(Object.getOwnPropertyDescriptor(object, "b")).toEqual({
            value: "b",
            writable: false,
            enumerable: true,
            configurable: false,
        });
        expect(delete object.a).toBeFalse();
    }

    // Objects of the same shape that are not frozen keep their attributes.
    const unfrozen = make(1);
    unfrozen.a = 2;
    expect(unfrozen.a).toBe(2);
    expect(Object.isFrozen(unfrozen)).toBeFalse();

    // Sealing an object of the same shape keeps its properties writable.
    const sealed = Object.seal(make(3));
    sealed.a = 4;
    expect(sealed.a).toBe(4);
    expect(Object.isSealed(sealed)).toBeTrue();
    expect(Object.isFrozen(sealed)).toBeFalse();
    expect(Object.isFrozen(Object.freeze(sealed))).toBeTrue();
});

test("objects with accessors, non-enumerable and already frozen properties", () => {
    let value = 1;
    const withAccessor = {
        get a() {
            return value;
        },
        set a(v) {
            value = v;
        },
        b: 2,
    };
    Object.freeze(withAccessor);
    withAccessor.a = 5;
    expect(value).toBe(5);
    expect(Object.getOwnPropertyDescriptor(withAccessor, "a").configurable).toBeFalse();
    expect(Object.isFrozen(withAccessor)).toBeTrue();

    const partly = { a: 1 };
    Object.defineProperty(partly, "b", { value: 2, writable: false, enumerable: false, configurable: true });
    Object.freeze(partly);
    expect(Object.getOwnPropertyDescriptor(partly, "b")).toEqual({
        value: 2,
        writable: false,
        enumerable: false,
        configurable: false,
    });
    expect(Object.isFrozen(partly)).toBeTrue();

    const empty = Object.freeze([]);
    expect(Object.isFrozen(empty)).toBeTrue();
    expect(() => {
        "use strict";
        empty.push(1);
    }).toThrow(TypeError);
    expect(Object.getOwnPropertyDescriptor(empty, "length").writable).toBeFalse();
});

test("integrity levels preserve accessors, symbols and private fields", () => {
    const symbol = Symbol();
    class C {
        #field = 1;
        setField(value) {
            this.#field = value;
            return this.#field;
        }
    }
    let reads = 0;
    for (let i = 0; i < 50; ++i) {
        const c = new C();
        c[symbol] = i;
        Object.defineProperty(c, "foo", {
            get() {
                ++reads;
                return 0;
            },
            configurable: true,
        });
        const getter = Object.getOwnPropertyDescriptor(c, "foo").get;
        Object.seal(c);
        expect(Object.isSealed(c)).toBeTrue();
        expect(Object.isFrozen(c)).toBeFalse();
        c[symbol] = i + 1;
        Object.freeze(c);
        expect(Object.isFrozen(c)).toBeTrue();
        expect(Object.isSealed(c)).toBeTrue();
        expect(Object.getOwnPropertyDescriptor(c, "foo").get).toBe(getter);
        expect(Object.getOwnPropertyDescriptor(c, "foo").configurable).toBeFalse();
        expect(c[symbol]).toBe(i + 1);
        expect(Reflect.set(c, symbol, -1)).toBeFalse();
        expect(c.setField(i)).toBe(i);
    }
    expect(reads).toBe(0);
});

test("sealing and freezing arrays accounts for holes, length and named properties", () => {
    for (const array of [[1, 2, 3], [1, , 3], [], Array(10000)]) {
        const originalKeys = Object.keys(array);
        const length = array.length;
        array.extra = 42;
        Object.seal(array);
        expect(Object.isSealed(array)).toBeTrue();
        expect(Object.isFrozen(array)).toBeFalse();
        expect(Object.keys(array)).toEqual([...originalKeys, "extra"]);
        expect(Reflect.set(array, length, 1)).toBeFalse();
        expect(Reflect.set(array, "length", length + 1)).toBeTrue();
        if (originalKeys.length) {
            expect(Reflect.set(array, 0, 10)).toBeTrue();
            expect(Reflect.deleteProperty(array, 0)).toBeFalse();
            expect(Reflect.set(array, "length", 0)).toBeFalse();
            expect(array.length).toBe(length);
        }
        Object.freeze(array);
        expect(Object.isFrozen(array)).toBeTrue();
        expect(Object.isSealed(array)).toBeTrue();
        expect(Reflect.set(array, 0, 11)).toBeFalse();
        expect(Reflect.set(array, "length", 0)).toBeFalse();
        expect(Reflect.set(array, "extra", 3)).toBeFalse();
        expect(Object.getOwnPropertyDescriptor(array, "length").writable).toBeFalse();
        expect(Object.keys(array)).toEqual([...originalKeys, "extra"]);
    }
});

test("indexed integrity checks honor attributes and preserve accessors", () => {
    let written = 0;
    const setter = v => (written = v);
    const a = Object.defineProperty([1, 2], 101, { set: setter, enumerable: false });
    Object.seal(a);
    expect(Object.isFrozen(a)).toBeFalse();
    expect(Object.isSealed(a)).toBeTrue();
    Object.freeze(a);
    a[101] = 20;
    expect(written).toBe(20);
    expect(Object.getOwnPropertyDescriptor(a, "101").set).toBe(setter);
    expect(Object.isFrozen(a)).toBeTrue();
    const o = { 3: 1, 400000: 2 };
    Object.preventExtensions(o);
    expect(Object.isSealed(o)).toBeFalse();
    Object.seal(o);
    expect(Object.isSealed(o)).toBeTrue();
    expect(Object.isFrozen(o)).toBeFalse();
    Object.freeze(o);
    expect(Object.isFrozen(o)).toBeTrue();
    expect(Object.keys(o)).toEqual(["3", "400000"]);
});

test("sealing and freezing a dictionary copy leaves the original writable", () => {
    const source = {};
    for (let i = 0; i < 200; ++i) source["key" + i] = i;
    const copy = Object.assign({}, source);
    expect(Object.keys(copy)).toEqual(Object.keys(source));
    const another = { ...source };
    Object.seal(copy);
    expect(Object.isSealed(copy)).toBeTrue();
    expect(Object.isFrozen(copy)).toBeFalse();
    expect(Reflect.deleteProperty(copy, "key0")).toBeFalse();
    expect(Reflect.set(copy, "key1", 42)).toBeTrue();
    Object.freeze(copy);
    expect(Reflect.set(copy, "key1", 1)).toBeFalse();
    expect(Object.isFrozen(copy)).toBeTrue();
    expect(copy.key1).toBe(42);
    expect(Object.isExtensible(source)).toBeTrue();
    expect(Reflect.deleteProperty(source, "key0")).toBeTrue();
    expect(Reflect.set(another, "key1", 99)).toBeTrue();
    expect(Object.keys(copy)).toHaveLength(200);
    expect(copy.key0).toBe(0);
    expect(source.key1).toBe(1);
});

test("freezing a dictionary preserves accessors, symbols and order", () => {
    let calls = 0;
    const key = Symbol();
    const object = {
        get first() {
            ++calls;
        },
        [key]: 17,
    };
    for (let i = 0; i < 200; ++i) object["k" + i] = i;
    delete object.k7;
    Object.defineProperty(object, "x", { value: 1, writable: true });
    const keys = Reflect.ownKeys(object);
    const getter = Object.getOwnPropertyDescriptor(object, "first").get;
    Object.freeze(object);
    expect(Object.isFrozen(object)).toBeTrue();
    expect(Reflect.ownKeys(object)).toEqual(keys);
    expect(Object.getOwnPropertyDescriptor(object, "first").get).toBe(getter);
    expect(Reflect.set(object, "x", 3)).toBeFalse();
    expect(Reflect.set(object, key, 5)).toBeFalse();
    expect(calls).toBe(0);
});

test("copies of a dictionary detach from shared sealed and frozen tables independently", () => {
    const source = {};
    for (let i = 0; i < 200; ++i) source["key" + i] = i;
    const one = Object.seal({ ...source });
    const two = Object.seal({ ...source });
    const frozen = Object.freeze({ ...source });
    Object.defineProperty(one, "key3", { writable: false });
    expect(Reflect.set(one, "key3", 100)).toBeFalse();
    expect(Reflect.set(two, "key3", 200)).toBeTrue();
    expect(Reflect.set(frozen, "key3", 300)).toBeFalse();
    Object.freeze(two);
    expect(Object.isFrozen(one)).toBeFalse();
    expect(Object.isFrozen(two)).toBeTrue();
    expect(Object.isFrozen(frozen)).toBeTrue();
    expect(two.key3).toBe(200);
    expect(frozen.key3).toBe(3);
    const three = Object.seal({ ...source });
    expect(Reflect.set(three, "key3", 300)).toBeTrue();
    expect(Reflect.deleteProperty(three, "key3")).toBeFalse();
    source.after = 42;
    expect(Object.freeze({ ...source }).after).toBe(42);
    expect(Object.hasOwn(frozen, "after")).toBeFalse();
});

test("only freezing reads each descriptor before changing a proxy property", () => {
    function changes(operation) {
        const log = [];
        const target = {
            data: 1,
            get accessor() {
                throw new Error("unexpected getter");
            },
        };
        operation(
            new Proxy(target, {
                getOwnPropertyDescriptor(target, key) {
                    log.push(["read", key]);
                    return Reflect.getOwnPropertyDescriptor(target, key);
                },
                defineProperty(target, key, descriptor) {
                    log.push(["define", key, descriptor]);
                    return Reflect.defineProperty(target, key, descriptor);
                },
            })
        );
        return log;
    }

    expect(changes(Object.seal)).toEqual([
        ["define", "data", { configurable: false }],
        ["define", "accessor", { configurable: false }],
    ]);
    expect(changes(Object.freeze)).toEqual([
        ["read", "data"],
        ["define", "data", { configurable: false, writable: false }],
        ["read", "accessor"],
        ["define", "accessor", { configurable: false }],
    ]);
});
