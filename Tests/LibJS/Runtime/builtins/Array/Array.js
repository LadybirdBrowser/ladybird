test("constructor properties", () => {
    expect(Array).toHaveLength(1);
    expect(Array.name).toBe("Array");
    expect(Array.prototype.length).toBe(0);
});

describe("errors", () => {
    test("invalid array length", () => {
        [-1, -100, -0.1, 0.1, 1.23, Infinity, -Infinity, NaN].forEach(value => {
            expect(() => {
                new Array(value);
            }).toThrowWithMessage(RangeError, "Invalid array length");
        });
    });
});

describe("normal behavior", () => {
    test("typeof", () => {
        expect(typeof Array()).toBe("object");
        expect(typeof new Array()).toBe("object");
    });

    test("constructor with single numeric argument", () => {
        var a = new Array(5);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(5);
    });

    test("constructor with single non-numeric argument", () => {
        var a = new Array("5");
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(1);
        expect(a[0]).toBe("5");
    });

    test("constructor with multiple numeric arguments", () => {
        var a = new Array(1, 2, 3);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(3);
        expect(a[0]).toBe(1);
        expect(a[1]).toBe(2);
        expect(a[2]).toBe(3);
    });

    test("constructor with single array argument", () => {
        var a = new Array([1, 2, 3]);
        expect(a instanceof Array).toBeTrue();
        expect(a).toHaveLength(1);
        expect(a[0][0]).toBe(1);
        expect(a[0][1]).toBe(2);
        expect(a[0][2]).toBe(3);
    });
});

test("an explicit prototype does not affect arrays created with the default prototype", () => {
    function Custom() {}
    const array = Reflect.construct(Array, [3], Custom);
    expect(Object.getPrototypeOf(array)).toBe(Custom.prototype);
    expect(Array.isArray(array)).toBeTrue();
    expect(array).toHaveLength(3);
    expect(0 in array).toBeFalse();

    const keys = Object.keys({ a: 1 });
    expect(Object.getPrototypeOf(keys)).toBe(Array.prototype);
    keys[2] = "c";
    expect(keys).toHaveLength(3);
    expect(1 in keys).toBeFalse();
    expect(Object.keys({ a: 1 })).toEqual(["a"]);
});

test("the prototype of a custom newTarget is read before validating the length", () => {
    let reads = 0;
    const target = new Proxy(Array, {
        get(target, key) {
            if (key === "prototype") ++reads;
            return target[key];
        },
    });
    expect(() => Reflect.construct(Array, [-1], target)).toThrow(RangeError);
    expect(reads).toBe(1);
    expect(Object.getPrototypeOf(Reflect.construct(Array, [], target))).toBe(Array.prototype);
    expect(reads).toBe(2);
});

test("array elements are created as own data properties", () => {
    class Subclass extends Array {
        set 0(value) {
            throw new Error("Unexpected setter call");
        }
    }

    for (const array of [new Subclass("a"), new Subclass("a", "b")]) {
        expect(Object.getOwnPropertyDescriptor(array, "0")).toEqual({
            value: "a",
            writable: true,
            enumerable: true,
            configurable: true,
        });
    }
    const holes = new Subclass(0xffffffff);
    expect(holes.length).toBe(0xffffffff);
    expect(Object.hasOwn(holes, 0)).toBeFalse();
    expect(() => new Subclass(0x100000000)).toThrow(RangeError);
});
