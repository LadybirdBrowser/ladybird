test("plain property", () => {
    let o = { foo: "bar" };

    expect(o).toHaveConfigurableProperty("foo");
    expect(o).toHaveEnumerableProperty("foo");
    expect(o).toHaveWritableProperty("foo");
    expect(o).toHaveValueProperty("foo", "bar");
    expect(o).not.toHaveGetterProperty("foo");
    expect(o).not.toHaveSetterProperty("foo");
});

test("symbol property", () => {
    let s = Symbol("foo");
    let o = { [s]: "bar" };

    expect(o).toHaveConfigurableProperty(s);
    expect(o).toHaveEnumerableProperty(s);
    expect(o).toHaveWritableProperty(s);
    expect(o).toHaveValueProperty(s, "bar");
    expect(o).not.toHaveGetterProperty(s);
    expect(o).not.toHaveSetterProperty(s);
});

test("getter property", () => {
    let o = { get foo() {} };

    expect(o).toHaveConfigurableProperty("foo");
    expect(o).toHaveEnumerableProperty("foo");
    expect(o).not.toHaveWritableProperty("foo");
    expect(o).not.toHaveValueProperty("foo");
    expect(o).toHaveGetterProperty("foo");
    expect(o).not.toHaveSetterProperty("foo");
});

test("setter property", () => {
    let o = { set foo(_) {} };

    expect(o).toHaveConfigurableProperty("foo");
    expect(o).toHaveEnumerableProperty("foo");
    expect(o).not.toHaveWritableProperty("foo");
    expect(o).not.toHaveValueProperty("foo");
    expect(o).not.toHaveGetterProperty("foo");
    expect(o).toHaveSetterProperty("foo");
});

test("indexed property", () => {
    let o = { 0: "foo" };

    expect(o).toHaveConfigurableProperty(0);
    expect(o).toHaveEnumerableProperty(0);
    expect(o).toHaveWritableProperty(0);
    expect(o).toHaveValueProperty(0, "foo");
    expect(o).not.toHaveGetterProperty(0);
    expect(o).not.toHaveSetterProperty(0);

    expect(o).toHaveConfigurableProperty("0");
    expect(o).toHaveEnumerableProperty("0");
    expect(o).toHaveWritableProperty("0");
    expect(o).toHaveValueProperty("0", "foo");
    expect(o).not.toHaveGetterProperty("0");
    expect(o).not.toHaveSetterProperty("0");
});

test("defined property", () => {
    let o = {};

    const attributes = {
        enumerable: false,
        writable: true,
        value: 10,
    };
    Object.defineProperty(o, "foo", attributes);
    Object.defineProperty(o, 1, attributes);

    expect(o).not.toHaveConfigurableProperty("foo");
    expect(o).not.toHaveEnumerableProperty("foo");
    expect(o).toHaveWritableProperty("foo");
    expect(o).toHaveValueProperty("foo", 10);
    expect(o).not.toHaveGetterProperty("foo");
    expect(o).not.toHaveSetterProperty("foo");

    expect(o).not.toHaveConfigurableProperty(1);
    expect(o).not.toHaveEnumerableProperty(1);
    expect(o).toHaveWritableProperty(1);
    expect(o).toHaveValueProperty(1, 10);
    expect(o).not.toHaveGetterProperty(1);
    expect(o).not.toHaveSetterProperty(1);
});

test("String object indexed properties", () => {
    expect("foo").toHaveValueProperty(0, "f");
    expect("foo").toHaveEnumerableProperty(0);
    expect("foo").not.toHaveConfigurableProperty(0);
    expect("foo").not.toHaveWritableProperty(0);

    expect("foo").toHaveValueProperty(1, "o");
});

test("complete descriptors create fresh objects with ordinary properties in order", () => {
    const object = {
        data: undefined,
        get accessor() {
            return 7;
        },
    };
    for (const [name, keys] of [
        ["data", ["value", "writable", "enumerable", "configurable"]],
        ["accessor", ["get", "set", "enumerable", "configurable"]],
    ]) {
        const first = Object.getOwnPropertyDescriptor(object, name);
        const second = Reflect.getOwnPropertyDescriptor(object, name);
        expect(first).not.toBe(second);
        expect(Object.getPrototypeOf(first)).toBe(Object.prototype);
        expect(Reflect.ownKeys(first)).toEqual(keys);
        for (const key of keys) {
            expect(first).toHaveWritableProperty(key);
            expect(first).toHaveEnumerableProperty(key);
            expect(first).toHaveConfigurableProperty(key);
            expect(first[key]).toBe(second[key]);
        }
        delete first[keys[0]];
        expect(Object.keys(second)).toEqual(keys);
    }
});

test("a proxy's defineProperty trap sees only the fields supplied", () => {
    const seen = [];
    const proxy = new Proxy(
        {},
        {
            defineProperty(target, key, descriptor) {
                seen.push(Object.keys(descriptor));
                return true;
            },
        }
    );
    Object.defineProperty(proxy, "x", { value: undefined });
    Object.defineProperty(proxy, "y", { set: undefined, enumerable: true });
    Object.defineProperty(proxy, "z", {});
    expect(seen).toEqual([["value"], ["set", "enumerable"], []]);
});

test("boxed string indices cannot be replaced by ordinary properties", () => {
    const string = new String("a\u{1f642}");
    const descriptor = { value: "\ud83d", writable: false, configurable: false, enumerable: true };
    expect(Reflect.defineProperty(string, 1, descriptor)).toBeTrue();
    expect(Reflect.defineProperty(string, 1, { value: "b" })).toBeFalse();
    expect(Reflect.defineProperty(string, 1, { get() {} })).toBeFalse();
    expect(Object.getOwnPropertyDescriptor(string, "1")).toEqual(descriptor);
    expect(Reflect.get(string, 1, {})).toBe("\ud83d");

    const getter = function () {
        return this.value;
    };
    Object.defineProperty(string, 3, { get: getter });
    expect(Object.getOwnPropertyDescriptor(string, 3).get).toBe(getter);
    expect(Reflect.get(string, 3, { value: 42 })).toBe(42);
    string["01"] = "ordinary";
    expect(string["01"]).toBe("ordinary");
});

test("short property names and index strings stay distinct", () => {
    const object = { "": 1, 1: 2, "01": 3, "1a": 4, a1: 5, "-0": 6, 0: 7, "a\0": 8 };
    for (const [i, name] of ["", "1", "01", "1a", "a1", "-0", "0", "a\0"].entries()) {
        const key = ("prefix" + name).slice(6);
        expect(Object.getOwnPropertyDescriptor(object, key).value).toBe(i + 1);
    }
    expect(Object.getOwnPropertyDescriptor(object, 1).value).toBe(2);
    expect(Object.getOwnPropertyDescriptor(object, -0).value).toBe(7);
});
