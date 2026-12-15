test("length is 3", () => {
    expect(Reflect.defineProperty).toHaveLength(3);
});

describe("errors", () => {
    test("target must be an object", () => {
        [null, undefined, "foo", 123, NaN, Infinity].forEach(value => {
            expect(() => {
                Reflect.defineProperty(value);
            }).toThrowWithMessage(TypeError, `${value} is not an object`);
        });
    });

    test("descriptor must be an object", () => {
        [null, undefined, "foo", 123, NaN, Infinity].forEach(value => {
            expect(() => {
                Reflect.defineProperty({}, "foo", value);
            }).toThrowWithMessage(TypeError, `${value} is not an object`);
        });
    });
});

describe("normal behavior", () => {
    test("initial value and non-writable", () => {
        var o = {};

        expect(o.foo).toBeUndefined();
        expect(Reflect.defineProperty(o, "foo", { value: 1, writable: false })).toBeTrue();
        expect(o.foo).toBe(1);
        o.foo = 2;
        expect(o.foo).toBe(1);
    });

    test("initial value and writable", () => {
        var o = {};

        expect(o.foo).toBeUndefined();
        expect(Reflect.defineProperty(o, "foo", { value: 1, writable: true })).toBeTrue();
        expect(o.foo).toBe(1);
        o.foo = 2;
        expect(o.foo).toBe(2);
    });

    test("can redefine value of configurable, writable property", () => {
        var o = {};

        expect(o.foo).toBeUndefined();
        expect(Reflect.defineProperty(o, "foo", { value: 1, configurable: true, writable: true })).toBeTrue();
        expect(o.foo).toBe(1);
        expect(Reflect.defineProperty(o, "foo", { value: 2 })).toBeTrue();
        expect(o.foo).toBe(2);
    });

    test("can redefine value of configurable, non-writable property", () => {
        var o = {};

        expect(o.foo).toBeUndefined();
        expect(Reflect.defineProperty(o, "foo", { value: 1, configurable: true, writable: false })).toBeTrue();
        expect(o.foo).toBe(1);
        expect(Reflect.defineProperty(o, "foo", { value: 2 })).toBeTrue();
        expect(o.foo).toBe(2);
    });

    test("cannot redefine value of non-configurable, non-writable property", () => {
        var o = {};

        expect(o.foo).toBeUndefined();
        expect(Reflect.defineProperty(o, "foo", { value: 1, configurable: false, writable: false })).toBeTrue();
        expect(o.foo).toBe(1);
        expect(Reflect.defineProperty(o, "foo", { value: 2 })).toBeFalse();
        expect(o.foo).toBe(1);
    });
});

test("a descriptor field is fetched from the receiver after a proxy has trap runs", () => {
    const calls = [];
    const proxy = new Proxy(
        {},
        {
            has(target, key) {
                calls.push(key);
                if (key !== "value") return false;
                descriptor.value = 42;
                return true;
            },
            get() {
                throw new Error("the receiver now has its own property");
            },
        }
    );
    const descriptor = Object.create(Object.create(proxy));
    const target = {};
    expect(Reflect.defineProperty(target, "x", descriptor)).toBeTrue();
    expect(target.x).toBe(42);
    expect(calls).toEqual(["enumerable", "configurable", "value", "writable", "get", "set"]);
});

test("an inherited descriptor getter can change later fields on the receiver", () => {
    const descriptor = Object.create({
        get enumerable() {
            this.value = 27;
            delete this.writable;
            return true;
        },
    });
    descriptor.writable = true;
    const target = {};
    expect(Reflect.defineProperty(target, "x", descriptor)).toBeTrue();
    expect(target.x).toBe(27);
    expect(target).toHaveEnumerableProperty("x");
    expect(target).not.toHaveWritableProperty("x");
});
