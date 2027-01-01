test("basic functionality", () => {
    var o = {};

    o.foo = 1;
    expect(o.propertyIsEnumerable("foo")).toBeTrue();
    expect(o.propertyIsEnumerable("bar")).toBeFalse();
    expect(o.propertyIsEnumerable()).toBeFalse();
    expect(o.propertyIsEnumerable(undefined)).toBeFalse();

    o.undefined = 2;
    expect(o.propertyIsEnumerable()).toBeTrue();
    expect(o.propertyIsEnumerable(undefined)).toBeTrue();

    expect(globalThis.propertyIsEnumerable("globalThis")).toBeFalse();
});

test("propertyIsEnumerable only needs the own property attributes", () => {
    const key = Symbol();
    const object = {
        get visible() {
            throw new Error("getter");
        },
        [key]: 123,
    };
    Object.defineProperty(object, "x", { value: 1 });
    Object.defineProperty(object, 4, { value: 2 });
    expect(object.propertyIsEnumerable(key)).toBeTrue();
    expect(object.propertyIsEnumerable("visible")).toBeTrue();
    expect(object.propertyIsEnumerable("x")).toBeFalse();
    expect(object.propertyIsEnumerable("4")).toBeFalse();
    expect(Object.create(object).propertyIsEnumerable(key)).toBeFalse();
    Object.defineProperty(object, key, { enumerable: false });
    expect(object.propertyIsEnumerable(key)).toBeFalse();
    const array = Object.freeze([1, , 3]);
    expect(array.propertyIsEnumerable("length")).toBeFalse();
    expect(array.propertyIsEnumerable(0)).toBeTrue();
    expect(array.propertyIsEnumerable(1)).toBeFalse();
    expect("ab".propertyIsEnumerable("1")).toBeTrue();
    expect("ab".propertyIsEnumerable("length")).toBeFalse();
});

test("propertyIsEnumerable coerces the key before inspecting the receiver", () => {
    const log = [];
    const key = {
        toString() {
            log.push("convert");
            return "name";
        },
    };
    expect(() => Object.prototype.propertyIsEnumerable.call(null, key)).toThrow(TypeError);
    const proxy = new Proxy(
        {},
        {
            getOwnPropertyDescriptor(_, name) {
                log.push(name);
                return { enumerable: true, configurable: true };
            },
        }
    );
    expect(proxy.propertyIsEnumerable(key)).toBeTrue();
    expect(log).toEqual(["convert", "convert", "name"]);
});
