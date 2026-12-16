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
