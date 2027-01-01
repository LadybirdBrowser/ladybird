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

test("packed indices precede named values and the result owns its elements", () => {
    const object = { a: 10, 0: 0, b: 20, 1: 1 };
    const first = Object.values(object);
    expect(first).toEqual([0, 1, 10, 20]);

    object[1] = 2;
    object.b = 30;
    first[0] = 100;
    expect(Object.values(object)).toEqual([0, 2, 10, 30]);
    expect(first).toEqual([100, 1, 10, 20]);

    Object.defineProperty(object, "a", { enumerable: false });
    object[Symbol()] = 40;
    expect(Object.values(object)).toEqual([0, 2, 30]);
});

test("copies of dictionaries retain the order and types of their keys", () => {
    const object = {};
    for (let i = 0; i < 160; ++i) object["k" + i] = i;
    object[Symbol()] = -1;
    delete object.k1;
    const copy = Object.assign({}, object);
    expect(Object.values(copy)).toEqual(Object.keys(object).map(key => object[key]));
});

test("accessors in every slot of a wide object are evaluated in order", () => {
    for (let position = 0; position < 19; ++position) {
        const object = {};
        for (let i = 0; i < 19; ++i) object["k" + i] = i;
        let reads = 0;
        Object.defineProperty(object, "k" + position, {
            get() {
                ++reads;
                return -1;
            },
        });
        expect(Object.values(object)[position]).toBe(-1);
        expect(Object.entries(object)[position]).toEqual(["k" + position, -1]);
        expect(Object.assign({}, object)["k" + position]).toBe(-1);
        expect(reads).toBe(3);
    }
});

test("a copied result does not expose spare storage when extended", () => {
    for (const n of [1, 2, 3, 5, 8, 11, 23, 64, 127, 255, 256, 257, 511, 512, 1023, 1024, 1025]) {
        const source = Array.from({ length: n }, (_, i) => ({ i }));
        const result = Object.values(source);
        result.length = n + 4;
        expect(result[0]).toBe(source[0]);
        expect(result[n - 1]).toBe(source[n - 1]);
        for (let i = n; i < n + 4; ++i) expect(Object.hasOwn(result, i)).toBeFalse();
    }
});

test("holey values precede filtered names when named slots move", () => {
    const object = { 0: "first", 3: "last", a: 10, [Symbol()]: 3, b: 4, c: null };
    Object.defineProperty(object, "a", { enumerable: false });
    delete object.b;
    object.b = 5;
    expect(Object.values(object)).toEqual(["first", "last", null, 5]);
    expect(Object.keys(object)).toEqual(["0", "3", "c", "b"]);
    delete object[0];
    object[60000] = 8;
    expect(Object.values(object)).toEqual(["last", 8, null, 5]);
});

test("the enumerable slots of a dictionary follow deletions and attribute changes", () => {
    const object = {};
    for (let i = 0; i < 257; ++i) object["k" + i] = i;
    object[Symbol()] = 123;
    function check() {
        const keys = Object.keys(object);
        const values = keys.map(k => object[k]);
        expect(Object.values(object)).toEqual(values);
        expect(Object.entries(object)).toEqual(keys.map((k, i) => [k, values[i]]));
    }
    check();
    delete object.k0;
    object.k0 = 700;
    check();
    Object.defineProperty(object, "k190", { enumerable: false });
    object.k10 = 99;
    gc();
    check();
    Object.defineProperty(object, "k190", { enumerable: true });
    check();
});
