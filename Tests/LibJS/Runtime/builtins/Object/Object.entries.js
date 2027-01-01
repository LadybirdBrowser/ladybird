describe("basic functionality", () => {
    test("length", () => {
        expect(Object.entries).toHaveLength(1);
        expect(Object.entries(true)).toHaveLength(0);
        expect(Object.entries(45)).toHaveLength(0);
        expect(Object.entries(-998)).toHaveLength(0);
        expect(Object.entries("abcd")).toHaveLength(4);
        expect(Object.entries([1, 2, 3])).toHaveLength(3);
        expect(Object.entries({ a: 1, b: 2, c: 3 })).toHaveLength(3);
    });

    test("entries with object", () => {
        let entries = Object.entries({ foo: 1, bar: 2, baz: 3 });

        expect(entries).toEqual([
            ["foo", 1],
            ["bar", 2],
            ["baz", 3],
        ]);
    });

    test("entries with objects with symbol keys", () => {
        let entries = Object.entries({ foo: 1, [Symbol("bar")]: 2, baz: 3 });

        expect(entries).toEqual([
            ["foo", 1],
            ["baz", 3],
        ]);
    });

    test("entries with array", () => {
        entries = Object.entries(["a", "b", "c"]);
        expect(entries).toEqual([
            ["0", "a"],
            ["1", "b"],
            ["2", "c"],
        ]);
    });

    test("result arrays ignore inherited indexed setters", () => {
        Object.defineProperty(Array.prototype, "0", {
            configurable: true,
            set() {
                throw new Error("Inherited setter must not be called");
            },
        });

        let entries;
        try {
            entries = Object.entries({ foo: 1 });
        } finally {
            delete Array.prototype[0];
        }

        expect(entries).toEqual([["foo", 1]]);
    });

    test("ignores non-enumerable properties", () => {
        let obj = { foo: 1 };
        Object.defineProperty(obj, "getFoo", {
            value: function () {
                return this.foo;
            },
        });
        let entries = Object.entries(obj);
        expect(entries).toEqual([["foo", 1]]);
    });

    test("delete key from getter", () => {
        const obj = {
            get a() {
                delete this.b;
                return 1;
            },
            b: 2,
        };

        expect(Object.entries(obj)).toEqual([["a", 1]]);
    });

    test("indexed property changed by a getter", () => {
        const deleted = {};
        Object.defineProperty(deleted, 0, {
            get() {
                delete deleted[1];
                return "a";
            },
            enumerable: true,
            configurable: true,
        });
        deleted[1] = "b";
        expect(Object.entries(deleted)).toEqual([["0", "a"]]);

        const hidden = {};
        Object.defineProperty(hidden, 0, {
            get() {
                Object.defineProperty(hidden, 1, { enumerable: false });
                return "a";
            },
            enumerable: true,
            configurable: true,
        });
        hidden[1] = "b";
        expect(Object.entries(hidden)).toEqual([["0", "a"]]);
    });
});

describe("errors", () => {
    test("null argument", () => {
        expect(() => {
            Object.entries(null);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });

    test("undefined argument", () => {
        expect(() => {
            Object.entries(undefined);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });
});

test("key-value pairs stay independent across enumerations and collections", () => {
    const source = { 0: null, 2: 5, a: 10, b: {}, c: undefined };
    const first = Object.entries(source);
    expect(first).toEqual([
        ["0", null],
        ["2", 5],
        ["a", 10],
        ["b", source.b],
        ["c", undefined],
    ]);
    gc();
    const next = Object.entries(source);
    first[0][0] = "changed";
    first[2][1] = 123;
    expect(next[0]).toEqual(["0", null]);
    expect(next[2]).toEqual(["a", 10]);
    expect(next[3][1]).toBe(source.b);
    expect(source.a).toBe(10);
    source[Symbol()] = 42;
    Object.defineProperty(source, "a", { enumerable: false });
    delete source.b;
    source.b = 5;
    expect(Object.entries(source)).toEqual([
        ["0", null],
        ["2", 5],
        ["c", undefined],
        ["b", 5],
    ]);
});

test("enumerating primitives reads UTF-16 code units and creates independent arrays", () => {
    for (const text of ["", "abc", "abcdefghijklmnopqrstuvw".repeat(5), "à\ud800x💜ö\udfff"]) {
        const units = text.split("");
        const indices = units.map((_, i) => String(i));
        expect(Object.keys(text)).toEqual(indices);
        expect(Object.getOwnPropertyNames(text)).toEqual([...indices, "length"]);
        expect(Object.getOwnPropertySymbols(text)).toEqual([]);
        expect(Object.values(text)).toEqual(units);
        expect(Object.entries(text)).toEqual(units.map((v, i) => [String(i), v]));
        expect(() => Reflect.ownKeys(text)).toThrow(TypeError);
    }
    for (const value of [false, 0, 1.25, 1n, Symbol()]) {
        expect(Object.keys(value)).toEqual([]);
        expect(Object.entries(value)).toEqual([]);
        expect(Object.values(value)).toEqual([]);
        expect(Object.getOwnPropertyNames(value)).toEqual([]);
        expect(Object.getOwnPropertySymbols(value)).toEqual([]);
    }
    const a = Object.entries("abc");
    a[0][0] = 42;
    expect(Object.entries("abc")[0]).toEqual(["0", "a"]);
});
