describe("correct behavior", () => {
    test("length", () => {
        expect(Object.keys).toHaveLength(1);
        expect(Object.keys(true)).toHaveLength(0);
        expect(Object.keys(45)).toHaveLength(0);
        expect(Object.keys(-998)).toHaveLength(0);
        expect(Object.keys("abcd")).toHaveLength(4);
        expect(Object.keys([1, 2, 3])).toHaveLength(3);
        expect(Object.keys({ a: 1, b: 2, c: 3 })).toHaveLength(3);
    });

    test("object argument", () => {
        let keys = Object.keys({ foo: 1, bar: 2, baz: 3 });
        expect(keys).toEqual(["foo", "bar", "baz"]);
    });

    test("object argument with symbol keys", () => {
        let keys = Object.keys({ foo: 1, [Symbol("bar")]: 2, baz: 3 });
        expect(keys).toEqual(["foo", "baz"]);
    });

    test("array argument", () => {
        let keys = Object.keys(["a", "b", "c"]);
        expect(keys).toEqual(["0", "1", "2"]);
    });

    test("ignores non-enumerable properties", () => {
        let obj = { foo: 1 };
        Object.defineProperty(obj, "getFoo", {
            value: function () {
                return this.foo;
            },
        });
        keys = Object.keys(obj);
        expect(keys).toEqual(["foo"]);
    });
});

describe("objects sharing a shape", () => {
    test("keys follow property changes of objects with the same shape", () => {
        const make = () => ({ a: 1, b: 2 });
        const first = make();
        const second = make();
        expect(Object.keys(first)).toEqual(["a", "b"]);
        second.c = 3;
        expect(Object.keys(second)).toEqual(["a", "b", "c"]);
        expect(Object.keys(first)).toEqual(["a", "b"]);
        delete second.a;
        expect(Object.keys(second)).toEqual(["b", "c"]);
        Object.defineProperty(second, "b", { enumerable: false });
        expect(Object.keys(second)).toEqual(["c"]);
        expect(Object.getOwnPropertyNames(second)).toEqual(["b", "c"]);
        expect(Object.keys(make())).toEqual(["a", "b"]);
    });

    test("returned arrays are fresh", () => {
        const object = { a: 1 };
        const keys = Object.keys(object);
        keys.push("x");
        expect(Object.keys(object)).toEqual(["a"]);
    });

    test("dictionary objects", () => {
        const object = {};
        const expected = [];
        for (let i = 0; i < 200; ++i) {
            object["p" + i] = i;
            expected.push("p" + i);
        }
        expect(Object.keys(object)).toEqual(expected);
        delete object.p50;
        expected.splice(50, 1);
        expect(Object.keys(object)).toEqual(expected);
        Object.defineProperty(object, "p60", { enumerable: false });
        expect(Object.keys(object)).not.toContain("p60");
        expect(Object.getOwnPropertyNames(object)).toContain("p60");
        object.p50 = 50;
        expect(Object.keys(object).at(-1)).toBe("p50");
    });

    test("symbols, functions and accessors", () => {
        const symbol = Symbol("s");
        const object = { a: 1, [symbol]: 2, get b() {} };
        expect(Object.keys(object)).toEqual(["a", "b"]);
        expect(Object.getOwnPropertyNames(object)).toEqual(["a", "b"]);
        function f() {}
        f.x = 1;
        expect(Object.keys(f)).toEqual(["x"]);
        expect(Object.getOwnPropertyNames(f)).toContain("prototype");
        const args = (function (a) {
            return arguments;
        })(1);
        expect(Object.getOwnPropertyNames(args)).toEqual(["0", "length", "callee"]);
    });

    test("indexed properties come first", () => {
        const object = { a: 1 };
        object[1] = 2;
        object[0] = 3;
        expect(Object.keys(object)).toEqual(["0", "1", "a"]);
    });
});

describe("errors", () => {
    test("null argument value", () => {
        expect(() => {
            Object.keys(null);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });

    test("undefined argument value", () => {
        expect(() => {
            Object.keys(undefined);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });
});

test("keys stay right as objects of the same shape change", () => {
    const make = () => ({ b: 1, a: 2, [Symbol("s")]: 3 });
    const first = make();
    expect(Object.keys(first)).toEqual(["b", "a"]);
    const second = make();
    expect(Object.keys(second)).toEqual(["b", "a"]);
    Object.defineProperty(second, "hidden", { value: 1, enumerable: false });
    second.c = 3;
    expect(Object.keys(second)).toEqual(["b", "a", "c"]);
    delete second.b;
    expect(Object.keys(second)).toEqual(["a", "c"]);
    second.b = 4;
    expect(Object.keys(second)).toEqual(["a", "c", "b"]);
    Object.defineProperty(second, "a", { enumerable: false });
    expect(Object.keys(second)).toEqual(["c", "b"]);
    expect(Object.keys(first)).toEqual(["b", "a"]);

    const withIndices = make();
    withIndices[1] = "x";
    withIndices[0] = "y";
    expect(Object.keys(withIndices)).toEqual(["0", "1", "b", "a"]);

    const dictionary = {};
    for (let i = 0; i < 200; ++i) dictionary["k" + i] = i;
    for (let i = 0; i < 198; ++i) delete dictionary["k" + i];
    expect(Object.keys(dictionary)).toEqual(["k198", "k199"]);
    dictionary.z = 1;
    expect(Object.keys(dictionary)).toEqual(["k198", "k199", "z"]);
});

test("enumerating a dictionary after removing all named keys", () => {
    const object = {};
    for (let i = 0; i < 200; ++i) object["k" + i] = i;
    object[1] = "one";
    const symbol = Symbol();
    object[symbol] = 42;
    expect(Reflect.ownKeys(object)).toHaveLength(202);
    delete object[symbol];
    for (let i = 0; i < 200; ++i) delete object["k" + i];
    expect(Reflect.ownKeys(object)).toEqual(["1"]);
    expect(Object.getOwnPropertySymbols(object)).toEqual([]);
    object.z = 0;
    object[symbol] = 42;
    expect(Reflect.ownKeys(object)).toEqual(["1", "z", symbol]);
});

test("index strings, length, names and symbols occupy consecutive parts of the result", () => {
    const symbol = Symbol();
    const array = Array.from({ length: 1025 }, (_, i) => i);
    array[symbol] = 3;
    array.name = 1;
    const indices = array.map(String);
    expect(Object.keys(array)).toEqual([...indices, "name"]);
    expect(Reflect.ownKeys(array)).toEqual([...indices, "length", "name", symbol]);
    delete array[2];
    Object.defineProperty(array, 3, { enumerable: false });
    indices.splice(2, 1);
    expect(Object.getOwnPropertyNames(array)).toEqual([...indices, "length", "name"]);
    indices.splice(2, 1);
    expect(Object.keys(array)).toEqual([...indices, "name"]);
    expect(Object.getOwnPropertySymbols(array)).toEqual([symbol]);
});

test("consecutive index strings survive collections and do not share array storage", () => {
    const array = Array.from({ length: 137 }, (_, i) => i);
    const keys = Object.keys(array);
    keys[3] = "changed";
    delete keys[49];
    keys.length = 99;
    gc();

    const fresh = Object.keys(array);
    for (let i = 0; i < array.length; ++i) expect(fresh[i]).toBe(String(i));
    expect(keys[3]).toBe("changed");
    expect(keys[49]).toBeUndefined();
    expect(keys).toHaveLength(99);
});

test("typed array key lists follow the current view and keep named properties", () => {
    const buffer = new ArrayBuffer(8, { maxByteLength: 20 });
    const tracking = new Uint16Array(buffer, 2);
    const fixed = new Uint16Array(buffer, 2, 2);
    const symbol = Symbol();
    for (const view of [tracking, fixed]) {
        view[symbol] = 5;
        view.a = "a";
        Object.defineProperty(view, "hidden", { value: 1 });
        Object.defineProperty(view, "length", {
            get() {
                throw new Error("length getter");
            },
        });
    }
    function check(view, n) {
        const indices = Array.from({ length: n }, (_, i) => String(i));
        expect(Object.keys(view)).toEqual([...indices, "a"]);
        expect(Object.getOwnPropertyNames(view)).toEqual([...indices, "a", "hidden", "length"]);
        expect(Object.getOwnPropertySymbols(view)).toEqual([symbol]);
        expect(Reflect.ownKeys(view)).toEqual([...indices, "a", "hidden", "length", symbol]);
        expect(Object.keys(view).length).toBe(n + 1);
        expect(Reflect.ownKeys(view).length).toBe(n + 4);
    }
    check(tracking, 3);
    check(fixed, 2);
    buffer.resize(5);
    check(tracking, 1);
    check(fixed, 0);
    buffer.resize(12);
    check(tracking, 5);
    check(fixed, 2);
    buffer.transfer();
    check(tracking, 0);
    check(fixed, 0);
});

test("enumerating gapped indices across the small integer string cache", () => {
    const array = [];
    const expected = [];
    for (let i = 0; i < 1031; ++i) {
        array.push(i);
        if (i % 5) expected.push(String(i));
        else delete array[i];
    }
    for (let i = 0; i < 3; ++i) {
        expect(Object.keys(array)).toEqual(expected);
        expect(Object.getOwnPropertyNames(array)).toEqual([...expected, "length"]);
        expect(Reflect.ownKeys(array)).toEqual([...expected, "length"]);
    }
});

test("key arrays detach independently on writes, deletes and changes of length", () => {
    const source = {};
    for (let i = 0; i < 80; ++i) source["name" + i] = i;
    const names = Object.getOwnPropertyNames(source);
    const keys = Object.keys(source);
    const all = Reflect.ownKeys(source);

    keys.length = 5;
    keys.length = 80;
    expect(5 in keys).toBeFalse();
    expect(79 in keys).toBeFalse();
    expect(keys[4]).toBe("name4");
    delete keys[1];
    keys[0] = "changed";
    names.reverse();
    names.splice(2, 1, "other");
    expect(names[0]).toBe("name79");
    expect(names[2]).toBe("other");
    expect(keys[2]).toBe("name2");
    expect(all.length).toBe(80);
    expect(all[0]).toBe("name0");
    expect(all[1]).toBe("name1");
    expect(all[79]).toBe("name79");
    expect(Object.keys(source)).toEqual(all);
});

test("bulk array writes leave other key lists unchanged", () => {
    const source = { a: 1, b: 2, c: 3, d: 4 };
    const original = Object.keys(source);
    const copied = Object.keys(source);
    const spliced = Object.keys(source);
    const filled = Object.keys(source);

    copied.copyWithin(1, 0, 3);
    expect(copied).toEqual(["a", "a", "b", "c"]);
    expect(spliced.splice(1, 2, "x")).toEqual(["b", "c"]);
    expect(spliced).toEqual(["a", "x", "d"]);
    filled.fill("z", 1, 3);
    expect(filled).toEqual(["a", "z", "z", "d"]);
    expect(original).toEqual(["a", "b", "c", "d"]);
    expect(Object.keys(source)).toEqual(original);
});

test("cached keys outlive changes to the source and moving collection", () => {
    const source = {};
    // Use enough keys that the storage takes a large cell.
    for (let i = 0; i < 1100; ++i) source["long key " + i] = i;
    const a = Symbol("a");
    const b = Symbol("b");
    source[a] = 1;
    source[b] = 2;
    const old = Object.keys(source);
    const symbols = Object.getOwnPropertySymbols(source);
    delete source[a];
    delete source["long key 0"];
    const keys = Object.keys(source);
    const names = Object.getOwnPropertyNames(source);
    runAfterMovingCollection(() => {
        expect(old[0]).toBe("long key 0");
        expect(old.pop()).toBe("long key 1099");
        expect(symbols).toEqual([a, b]);
        Object.seal(keys);
        keys[0] = "changed";
        Object.freeze(names);
        gc();
        expect(names[0]).toBe("long key 1");
        expect(names.at(-1)).toBe("long key 1099");
        expect(keys[0]).toBe("changed");
        expect(Object.keys(source)).toEqual(names);
        expect(Object.getOwnPropertySymbols(source)).toEqual([b]);
    });
});
