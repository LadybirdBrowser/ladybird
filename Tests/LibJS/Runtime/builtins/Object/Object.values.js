describe("correct behavior", () => {
    test("lengths", () => {
        expect(Object.values).toHaveLength(1);
        expect(Object.values(true)).toHaveLength(0);
        expect(Object.values(45)).toHaveLength(0);
        expect(Object.values(-998)).toHaveLength(0);
        expect(Object.values("abcd")).toHaveLength(4);
        expect(Object.values([1, 2, 3])).toHaveLength(3);
        expect(Object.values({ a: 1, b: 2, c: 3 })).toHaveLength(3);
    });

    test("object argument", () => {
        let values = Object.values({ foo: 1, bar: 2, baz: 3 });
        expect(values).toEqual([1, 2, 3]);
    });

    test("object argument with symbol keys", () => {
        let values = Object.values({ foo: 1, [Symbol("bar")]: 2, baz: 3 });
        expect(values).toEqual([1, 3]);
    });

    test("array argument", () => {
        let values = Object.values(["a", "b", "c"]);
        expect(values).toEqual(["a", "b", "c"]);
    });

    test("ignores non-enumerable properties", () => {
        let obj = { foo: 1 };
        Object.defineProperty(obj, "getFoo", {
            value: function () {
                return this.foo;
            },
        });
        let values = Object.values(obj);
        expect(values).toEqual([1]);
    });

    test("rechecks dictionary properties after getter side effects", () => {
        const exposesProtectedValue = paddingCount => {
            const object = {};
            for (let i = 0; i < paddingCount; ++i) object[`padding${i}`] = i;
            Object.defineProperty(object, "trigger", {
                enumerable: true,
                get() {
                    Object.defineProperty(object, "secret", { enumerable: false });
                    return "triggered";
                },
            });
            object.secret = "protected";
            return Object.values(object).includes("protected");
        };

        expect(exposesProtectedValue(127)).toBeFalse();
        expect(exposesProtectedValue(126)).toBeFalse();
    });

    test("rechecks indexed properties after getter side effects", () => {
        const array = [];
        Object.defineProperty(array, 0, {
            get() {
                Object.defineProperty(array, 1, { enumerable: false });
                return "a";
            },
            enumerable: true,
            configurable: true,
        });
        array[1] = "b";
        array[2] = "c";
        expect(Object.values(array)).toEqual(["a", "c"]);
    });
});

describe("errors", () => {
    test("null argument", () => {
        expect(() => {
            Object.values(null);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });

    test("undefined argument", () => {
        expect(() => {
            Object.values(undefined);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });
});

test("values and entries read moved dictionary slots in enumeration order", () => {
    const object = {};
    for (let i = 0; i < 200; ++i) object["key" + i] = i;
    const values = Object.values(object);
    expect(values).toEqual(Array.from({ length: 200 }, (_, i) => i));
    delete object.key0;
    delete object.key77;
    object.key0 = "new";
    object[Symbol("key")] = "symbol";
    Object.defineProperty(object, "key1", { enumerable: false });
    const keys = Object.keys(object);
    expect(Object.values(object)).toEqual(keys.map(key => object[key]));
    expect(Object.entries(object)).toEqual(keys.map(key => [key, object[key]]));
    expect(values[0]).toBe(0);
    expect(values[199]).toBe(199);
});

test("a getter in a dictionary can remove later properties during Object.values", () => {
    const object = {
        get first() {
            delete this.key10;
            this.key150 = "changed";
            return 0;
        },
    };
    for (let i = 1; i < 200; ++i) object["key" + i] = i;
    const values = Object.values(object);
    expect(values).toHaveLength(199);
    expect(values[10]).toBe(11);
    expect(values[149]).toBe("changed");
    expect(values[198]).toBe(199);
});
