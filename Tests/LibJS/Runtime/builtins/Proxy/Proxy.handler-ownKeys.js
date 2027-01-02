test("ownKeys preserves the order of string, index and symbol keys", () => {
    const first = Symbol("key");
    const second = Symbol("key");
    const target = Object.seal({ [first]: 1, [second]: 2, name: 3, 42: 4, "042": 5 });
    const keys = [second, "042", "name", first, "42"];
    const proxy = new Proxy(target, { ownKeys: () => keys });

    expect(Reflect.ownKeys(proxy)).toEqual(keys);
    keys[0] = Symbol("key");
    expect(() => Reflect.ownKeys(proxy)).toThrow(TypeError);
    keys[0] = second;
    keys.push(first);
    expect(() => Reflect.ownKeys(proxy)).toThrowWithMessage(
        TypeError,
        "Proxy handler's ownKeys trap violates invariant: the result list may not contain duplicate elements"
    );
});

describe("[[OwnPropertyKeys]] invariants", () => {
    test("the whole list is read before checking for duplicates", () => {
        const keys = ["x", "x"];
        Object.defineProperty(keys, 2, {
            get() {
                throw new Error("last key");
            },
        });
        const proxy = new Proxy({}, { ownKeys: () => keys });
        expect(() => Reflect.ownKeys(proxy)).toThrowWithMessage(Error, "last key");
    });

    test("read every descriptor before reporting the first missing non-configurable key", () => {
        const object = { a: 1, b: 2, c: 3 };
        Object.defineProperty(object, "b", { configurable: false });
        Object.defineProperty(object, "c", { configurable: false });
        Object.preventExtensions(object);

        const visited = [];
        const target = new Proxy(object, {
            getOwnPropertyDescriptor(target, key) {
                visited.push(key);
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
        });
        const proxy = new Proxy(target, { ownKeys: () => [] });

        expect(() => Reflect.ownKeys(proxy)).toThrowWithMessage(
            TypeError,
            "Proxy handler's ownKeys trap violates invariant: cannot skip non-configurable property 'b'"
        );
        expect(visited).toEqual(["a", "b", "c"]);
    });

    test("result list of a huge length fails on its first element", () => {
        const proxy = new Proxy(
            {},
            {
                ownKeys() {
                    return { length: Infinity };
                },
            }
        );

        expect(() => {
            Reflect.ownKeys(proxy);
        }).toThrowWithMessage(
            TypeError,
            "Proxy handler's ownKeys trap violates invariant: the type of each result list element is either String or Symbol"
        );
    });

    test("cannot report new property of non-extensible object", () => {
        const target = Object.preventExtensions({});
        const handler = {
            ownKeys() {
                return ["foo", "bar", "baz"];
            },
        };
        const proxy = new Proxy(target, handler);

        expect(() => {
            Reflect.ownKeys(proxy);
        }).toThrowWithMessage(
            TypeError,
            "Proxy handler's ownKeys trap violates invariant: cannot report new property 'foo' of non-extensible object"
        );
    });

    test("cannot skip property of non-extensible object", () => {
        const target = Object.preventExtensions({ foo: null });
        const handler = {
            ownKeys() {
                return ["bar", "baz"];
            },
        };
        const proxy = new Proxy(target, handler);

        expect(() => {
            Reflect.ownKeys(proxy);
        }).toThrowWithMessage(
            TypeError,
            "Proxy handler's ownKeys trap violates invariant: cannot skip property 'foo' of non-extensible object"
        );
    });

    test("cannot skip non-configurable property", () => {
        const target = Object.defineProperty({}, "foo", { configurable: false });
        const handler = {
            ownKeys() {
                return ["bar", "baz"];
            },
        };
        const proxy = new Proxy(target, handler);

        expect(() => {
            Reflect.ownKeys(proxy);
        }).toThrowWithMessage(
            TypeError,
            "Proxy handler's ownKeys trap violates invariant: cannot skip non-configurable property 'foo'"
        );
    });
});
