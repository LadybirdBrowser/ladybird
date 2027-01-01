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

test("typed array enumeration reads the current view before the named values", () => {
    for (const ctor of [
        Int8Array,
        Uint8Array,
        Uint8ClampedArray,
        Int16Array,
        Uint16Array,
        Int32Array,
        Uint32Array,
        Float16Array,
        Float32Array,
        Float64Array,
        BigInt64Array,
        BigUint64Array,
    ]) {
        const big = ctor === BigInt64Array || ctor === BigUint64Array;
        const values = big ? [5n, -1n, 0n, 1n << 63n] : [1, -3, 0, -0, 5.75, NaN, -Infinity, 4294967295, 0x80000000];
        const full = new ctor(values);
        const view = full.subarray(1);
        view[Symbol()] = 123;
        Object.defineProperty(view, "length", { value: 0 });
        view.extra = { value: 1 };
        const expected = [...view];
        expect(Object.values(view)).toEqual([...expected, view.extra]);
        expect(Object.entries(view)).toEqual([...expected.map((v, i) => [String(i), v]), ["extra", view.extra]]);
    }
});

test("resizing from an enumerable getter affects the next enumeration", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const view = new Uint8Array(buffer);
    view.set([5, 6, 7, 8]);
    expect(Object.values(view)).toEqual([5, 6, 7, 8]);
    buffer.resize(2);
    expect(Object.entries(view)).toEqual([
        ["0", 5],
        ["1", 6],
    ]);
    let reads = 0;
    Object.defineProperty(view, "tail", {
        enumerable: true,
        configurable: true,
        get() {
            ++reads;
            buffer.resize(0);
            return "tail";
        },
    });
    expect(Object.values(view)).toEqual([5, 6, "tail"]);
    expect(reads).toBe(1);
    delete view.tail;
    buffer.resize(1);
    expect(Object.values(view)).toEqual([0]);
    view.x = true;
    buffer.transfer();
    expect(Object.entries(view)).toEqual([["x", true]]);
});

test("enumerating a subarray converts every lane like an individual element read", () => {
    for (const ctor of [
        Uint8Array,
        Int8Array,
        Uint16Array,
        Int16Array,
        Uint32Array,
        Int32Array,
        Float16Array,
        Float32Array,
        Float64Array,
    ]) {
        const bytes = Uint8Array.from({ length: 75 * ctor.BYTES_PER_ELEMENT }, (_, i) => i * 19 + 103);
        const view = new ctor(bytes.buffer, ctor.BYTES_PER_ELEMENT, 71);
        const values = Object.values(view);
        expect(values).toHaveLength(view.length);
        for (let i = 0; i < view.length; ++i) expect(values[i]).toBe(view[i]);
    }
});

test("enumerating BigInt views handles a partial last batch and both signs", () => {
    const source = Array.from({ length: 76 }, (_, i) => (1n << 63n) + BigInt(i));
    for (const ctor of [BigInt64Array, BigUint64Array]) {
        const view = new ctor(source).subarray(3);
        expect(Object.values(view)).toEqual([...view]);
        expect(Object.entries(view)).toEqual([...view].map((value, index) => [String(index), value]));
    }
});

test("enumerating non-default indices filters hidden accessors and respects getter effects", () => {
    const object = { 5: 1, 90000: 10, end: 100 };
    Object.defineProperty(object, 3, { value: 2, enumerable: true });
    let reads = 0;
    Object.defineProperty(object, 4, {
        configurable: true,
        get() {
            ++reads;
            delete object[5];
            object.end = 200;
            return 3;
        },
    });
    expect(Object.values(object)).toEqual([2, 1, 10, 100]);
    expect(Object.entries(object)).toEqual([
        ["3", 2],
        ["5", 1],
        ["90000", 10],
        ["end", 100],
    ]);
    expect(reads).toBe(0);
    Object.defineProperty(object, 4, { enumerable: true });
    expect(Object.values(object)).toEqual([2, 3, 10, 200]);
    expect(reads).toBe(1);
    expect(Object.entries(Object.freeze([1, , 3]))).toEqual([
        ["0", 1],
        ["2", 3],
    ]);
});

test("dense sealed and frozen arrays keep index order when enumerated", () => {
    const indices = Array.from({ length: 300 }, (_, i) => String(i));
    const values = indices.map(key => ({ key }));
    const pairs = values.map(value => [value.key, value]);
    for (const array of [Object.seal(values.slice()), Object.freeze(values.slice())]) {
        expect(Object.keys(array)).toEqual(indices);
        expect(Object.values(array)).toEqual(values);
        expect(Object.entries(array)).toEqual(pairs);
        expect(Object.getOwnPropertyNames(array)).toEqual([...indices, "length"]);
    }
});

test("enumerating only present indices before named properties", () => {
    const hidden = Symbol();
    const array = [1, , undefined, , 5];
    array.length = 100;
    array[hidden] = 9;
    array.tail = "end";
    expect(Object.values(array)).toEqual([1, undefined, 5, "end"]);
    expect(Object.entries(array)).toEqual([
        ["0", 1],
        ["2", undefined],
        ["4", 5],
        ["tail", "end"],
    ]);

    array[4294967294] = "last";
    delete array[2];
    array[30] = 6;
    Object.defineProperty(array, 3, { value: 4 });
    expect(Object.keys(array)).toEqual(["0", "4", "30", "4294967294", "tail"]);
    expect(Object.values(array)).toEqual([1, 5, 6, "last", "end"]);
    expect(Object.entries(array)).toEqual([
        ["0", 1],
        ["4", 5],
        ["30", 6],
        ["4294967294", "last"],
        ["tail", "end"],
    ]);
    expect(Reflect.ownKeys(array)).toEqual(["0", "3", "4", "30", "4294967294", "length", "tail", hidden]);
});

test("packing values preserves every pattern of holes and short tails", () => {
    const values = [null, 1.25, Symbol(), {}, -0, NaN, 1n, undefined, true, "last"];
    for (let mask = 0; mask < 256; ++mask) {
        const input = values.slice();
        const expected = [];
        for (let i = 0; i < values.length; ++i) {
            if (mask & (1 << i)) delete input[i];
            else expected.push(values[i]);
        }
        input.length += 2;
        const actual = Object.values(input);
        expect(actual).toHaveLength(expected.length);
        for (let i = 0; i < expected.length; ++i) expect(actual[i]).toBe(expected[i]);
    }
});
