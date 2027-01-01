test("length is 1", () => {
    expect(Object.seal).toHaveLength(1);
});

describe("normal behavior", () => {
    test("returns given argument", () => {
        const o = {};
        expect(Object.seal(42)).toBe(42);
        expect(Object.seal("foobar")).toBe("foobar");
        expect(Object.seal(o)).toBe(o);
    });

    test("prevents addition of new properties", () => {
        const o = {};
        expect(o.foo).toBeUndefined();
        Object.seal(o);
        o.foo = "bar";
        expect(o.foo).toBeUndefined();
    });

    test("prevents deletion of existing properties", () => {
        const o = { foo: "bar" };
        expect(o.foo).toBe("bar");
        Object.seal(o);
        delete o.foo;
        expect(o.foo).toBe("bar");
    });

    test("prevents changing attributes of existing properties", () => {
        const o = { foo: "bar" };
        Object.seal(o);
        expect(Object.defineProperty(o, "foo", {})).toBe(o);
        expect(Object.defineProperty(o, "foo", { configurable: false })).toBe(o);
        expect(() => {
            Object.defineProperty(o, "foo", { configurable: true });
        }).toThrowWithMessage(TypeError, "Object's [[DefineOwnProperty]] method returned false");
    });

    test("doesn't prevent changing value of existing properties", () => {
        const o = { foo: "bar" };
        expect(o.foo).toBe("bar");
        Object.seal(o);
        o.foo = "baz";
        expect(o.foo).toBe("baz");
    });

    // #6469
    test("works with indexed properties", () => {
        const a = ["foo"];
        expect(a[0]).toBe("foo");
        Object.seal(a);
        a[0] = "bar";
        a[1] = "baz";
        expect(a[0]).toBe("bar");
        expect(a[1]).toBeUndefined();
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
        Object.seal(o);
        o.foo = "baz";
        expect(o.foo).toBe("baz");
    });
});

test("making one sealed index read-only preserves all the other attributes", () => {
    for (const object of [[1, 2, 3], [1, , 3], { 0: 1, 1: 2, 2: 3 }]) {
        Object.seal(object);
        Object.defineProperty(object, 0, { writable: false });
        expect(Object.isSealed(object)).toBeTrue();
        expect(Object.isFrozen(object)).toBeFalse();
        expect(Reflect.set(object, 0, 9)).toBeFalse();
        expect(Reflect.set(object, 2, 9)).toBeTrue();
        expect(Reflect.deleteProperty(object, 2)).toBeFalse();
        expect(Object.getOwnPropertyDescriptor(object, 2)).toEqual({
            value: 9,
            writable: true,
            enumerable: true,
            configurable: false,
        });
        expect(
            Reflect.defineProperty(object, 2, { value: 3, writable: true, enumerable: true, configurable: true })
        ).toBeFalse();
        expect(object[2]).toBe(9);
    }
});

test("sealed array length can grow and shrink past holes only", () => {
    const array = Object.seal([{ x: 1 }, , 3, ,]);
    array.length = 10000;
    expect(Reflect.set(array, 1, 7)).toBeFalse();
    expect(Reflect.set(array, 10, 7)).toBeFalse();
    expect(Reflect.set(array, "length", 5)).toBeTrue();
    expect(Reflect.set(array, "length", 1)).toBeFalse();
    expect(array.length).toBe(3);
    expect(Object.keys(array)).toEqual(["0", "2"]);
    expect(Object.values(array)).toEqual([{ x: 1 }, 3]);
    expect(Reflect.set(array, 2, 42)).toBeTrue();
    Object.freeze(array);
    expect(Reflect.set(array, 2, 9)).toBeFalse();
    expect(Reflect.set(array, "length", 10)).toBeFalse();
    expect(JSON.stringify(array)).toBe('[{"x":1},null,42]');
    const copy = { ...array };
    expect(Reflect.ownKeys(copy)).toEqual(["0", "2"]);
    expect(copy).toEqual({ 0: { x: 1 }, 2: 42 });
    expect(Object.getOwnPropertyDescriptor(copy, "2")).toEqual({
        value: 42,
        writable: true,
        enumerable: true,
        configurable: true,
    });
});

test("sealed and frozen elements remain live across a collection", () => {
    const arrays = [Object.seal([{ a: 1 }, { b: 2 }]), Object.freeze([{ a: 3 }, , { b: 4 }])];
    runAfterMovingCollection(() => {
        arrays[0][0] = { a: 10 };
        gc();
        expect(arrays[0][0].a).toBe(10);
        expect(arrays[0][1].b).toBe(2);
        expect(arrays[1][0].a).toBe(3);
        expect(arrays[1][2].b).toBe(4);
    });
});

test("keeping shared dictionary descriptors through moving collection", () => {
    const source = {};
    for (let i = 0; i < 200; ++i) source["key" + i] = { i };
    Object.seal({ ...source });
    Object.freeze({ ...source });
    runAfterMovingCollection(() => {
        const sealed = Object.seal({ ...source });
        const frozen = Object.freeze({ ...source });
        expect(Reflect.set(sealed, "key2", 0)).toBeTrue();
        expect(Reflect.set(frozen, "key2", 0)).toBeFalse();
        expect(frozen.key2.i).toBe(2);
        expect(Object.keys(sealed)).toEqual(Object.keys(source));
    });
});
