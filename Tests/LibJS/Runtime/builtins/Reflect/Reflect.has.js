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
