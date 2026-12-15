test("length is 2", () => {
    expect(Reflect.has).toHaveLength(2);
});

describe("errors", () => {
    test("target must be an object", () => {
        [null, undefined, "foo", 123, NaN, Infinity].forEach(value => {
            expect(() => {
                Reflect.has(value);
            }).toThrowWithMessage(TypeError, `${value} is not an object`);
        });
    });
});

describe("normal behavior", () => {
    test("regular object has property", () => {
        expect(Reflect.has({})).toBeFalse();
        expect(Reflect.has({ undefined })).toBeTrue();
        expect(Reflect.has({ 0: "1" }, "0")).toBeTrue();
        expect(Reflect.has({ foo: "bar" }, "foo")).toBeTrue();
        expect(Reflect.has({ bar: "baz" }, "foo")).toBeFalse();
        expect(Reflect.has({}, "toString")).toBeTrue();
    });

    test("array has property", () => {
        expect(Reflect.has([])).toBeFalse();
        expect(Reflect.has([], 0)).toBeFalse();
        expect(Reflect.has([1, 2, 3], "0")).toBeTrue();
        expect(Reflect.has([1, 2, 3], 0)).toBeTrue();
        expect(Reflect.has([1, 2, 3], 1)).toBeTrue();
        expect(Reflect.has([1, 2, 3], 2)).toBeTrue();
        expect(Reflect.has([1, 2, 3], 3)).toBeFalse();
        expect(Reflect.has([], "pop")).toBeTrue();
    });

    test("string object has property", () => {
        expect(Reflect.has(new String())).toBeFalse();
        expect(Reflect.has(new String("foo"), "0")).toBeTrue();
        expect(Reflect.has(new String("foo"), 0)).toBeTrue();
        expect(Reflect.has(new String("foo"), 1)).toBeTrue();
        expect(Reflect.has(new String("foo"), 2)).toBeTrue();
        expect(Reflect.has(new String("foo"), 3)).toBeFalse();
        expect(Reflect.has(new String("foo"), "charAt")).toBeTrue();
    });
});

test("inherited property checks stop at stored properties and respect exotic prototypes", () => {
    const symbol = Symbol();
    const seen = [];
    const proxy = new Proxy(
        {},
        {
            has(target, key) {
                seen.push(key);
                return key === "virtual";
            },
        }
    );
    const holder = Object.create(proxy, {
        accessor: {
            get() {
                throw new Error("getter called");
            },
        },
        [symbol]: { value: undefined },
        5: { set(value) {} },
    });
    const object = Object.create(holder);
    expect("accessor" in object).toBeTrue();
    expect(Reflect.has(object, symbol)).toBeTrue();
    expect(5 in object).toBeTrue();
    expect("virtual" in object).toBeTrue();
    expect(Reflect.has(object, 4)).toBeFalse();
    expect(seen).toEqual(["virtual", "4"]);
});

test("string objects expose code units and can have additional indexed properties", () => {
    const string = new String("a\u{1f642}");
    const seen = [];
    Object.setPrototypeOf(
        string,
        new Proxy(
            {},
            {
                has(target, key) {
                    seen.push(key);
                    return key === "3";
                },
            }
        )
    );
    Object.defineProperty(string, 4, {
        get() {
            throw new Error("checking for a property must not read its value");
        },
    });
    const child = Object.create(string);
    for (const index of [0, "1", 2, 4]) {
        expect(Object.hasOwn(string, index)).toBeTrue();
        expect(index in child).toBeTrue();
    }
    expect(Object.hasOwn(string, 3)).toBeFalse();
    expect(Reflect.has(child, 3)).toBeTrue();
    expect(Reflect.has(child, "01")).toBeFalse();
    expect(Reflect.has(child, "-0")).toBeFalse();
    expect(seen).toEqual(["3", "01", "-0"]);
});

test("array indices distinguish holes, inherited elements and own accessors", () => {
    const array = [1, , undefined];
    Object.setPrototypeOf(array, [0, 1]);
    const child = Object.create(array);
    expect(Object.hasOwn(array, 1)).toBeFalse();
    expect(1 in child).toBeTrue();
    expect(Object.hasOwn(array, 2)).toBeTrue();
    expect(2 in child).toBeTrue();
    delete array[2];
    expect(2 in child).toBeFalse();
    Object.defineProperty(array, 2, {
        get() {
            throw new Error("unexpected getter");
        },
    });
    expect(Object.hasOwn(array, 2)).toBeTrue();
    expect(2 in child).toBeTrue();
    expect(3 in child).toBeFalse();
});
