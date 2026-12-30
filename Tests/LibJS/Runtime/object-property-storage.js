test("named properties survive storage growth and garbage collection", () => {
    const objects = [];
    for (let count of [1, 2, 3, 5, 9, 17, 100, 1100, 2500]) {
        const object = {};
        for (let i = 0; i < count; ++i) object["p" + i] = i * 2;
        objects.push([object, count]);
        gc();
    }
    gc();
    for (const [object, count] of objects) {
        expect(Object.keys(object)).toHaveLength(count);
        for (let i = 0; i < count; ++i) expect(object["p" + i]).toBe(i * 2);
    }
});

test("property values in storage keep objects alive", () => {
    const object = {};
    for (let i = 0; i < 40; ++i) object["p" + i] = { value: i, nested: [i, String(i)] };
    for (let i = 0; i < 1000; ++i) ({ garbage: [i] });
    gc();
    gc();
    for (let i = 0; i < 40; ++i) {
        expect(object["p" + i].value).toBe(i);
        expect(object["p" + i].nested[1]).toBe(String(i));
    }
});

test("cached property additions grow storage in the middle of adding", () => {
    function build(count) {
        const object = {};
        // The same additions every time, so the later objects take them from property lookup caches.
        for (let i = 0; i < count; ++i) object["q" + i] = { i };
        return object;
    }
    const kept = [];
    for (let round = 0; round < 50; ++round) {
        kept.push(build(30));
        if (round % 10 === 0) gc();
    }
    gc();
    for (const object of kept) {
        for (let i = 0; i < 30; ++i) expect(object["q" + i].i).toBe(i);
    }
});

test("array elements survive storage growth and garbage collection", () => {
    const arrays = [];
    for (let length of [1, 4, 5, 13, 100, 1023, 1024, 1025, 5000]) {
        const array = [];
        for (let i = 0; i < length; ++i) array.push({ i });
        arrays.push(array);
        gc();
    }
    gc();
    for (const array of arrays) {
        for (let i = 0; i < array.length; ++i) expect(array[i].i).toBe(i);
    }
});

test("holey arrays and arrays that go through dictionary storage", () => {
    const holey = [];
    holey[10] = "ten";
    holey[3] = "three";
    gc();
    expect(holey.length).toBe(11);
    expect(holey[3]).toBe("three");
    expect(holey[4]).toBeUndefined();
    expect(4 in holey).toBeFalse();

    const sparse = [];
    sparse[100000] = { far: true };
    sparse[0] = { near: true };
    gc();
    expect(sparse[100000].far).toBeTrue();
    expect(sparse[0].near).toBeTrue();

    const object = { length: 0 };
    Object.defineProperty(object, 0, { value: "a", writable: false, configurable: true });
    object[1] = "b";
    delete object[0];
    object[0] = "c";
    gc();
    expect(object[0]).toBe("c");
    expect(object[1]).toBe("b");
});

test("sparse indices and attributes survive growth, deletion and collection", () => {
    const array = Array.from({ length: 1024 }, (_, i) => ({ i }));
    delete array[1];
    Object.defineProperty(array, 0, { value: "zero", writable: false, enumerable: false, configurable: false });
    for (let i = 0; i < 2048; ++i) array[4096 * (i + 1)] = { i };
    for (let i = 0; i < 2048; i += 2) delete array[4096 * (i + 1)];
    array[4294967294] = "last";
    array[4294967295] = "named";
    gc();

    expect(array.length).toBe(4294967295);
    expect(array[0]).toBe("zero");
    expect(1 in array).toBeFalse();
    expect(array[1023].i).toBe(1023);
    expect(4096 in array).toBeFalse();
    expect(array[8192].i).toBe(1);
    expect(array[4294967294]).toBe("last");
    expect(Object.keys(array)).not.toContain("0");
    expect(Reflect.set(array, "length", 0)).toBeFalse();
    expect(array.length).toBe(1);
    expect(array[0]).toBe("zero");
    expect(4294967294 in array).toBeFalse();
    expect(array[4294967295]).toBe("named");
});

test("growing and truncating past elements with different attributes", () => {
    const array = [];
    Object.defineProperty(array, 7, { value: 7, configurable: false, enumerable: true });
    Object.defineProperty(array, 3, { value: 3, configurable: false });
    Object.defineProperty(array, 9, { get: () => 99, configurable: true });
    for (let i = 0; i < 2048; ++i) {
        if (!(i in array)) array[i] = i;
    }
    expect(array[9]).toBe(99);
    expect(Reflect.set(array, "7", 8)).toBeFalse();
    expect(Reflect.set(array, "length", 2)).toBeFalse();
    expect(array.length).toBe(8);
    expect(9 in array).toBeFalse();
    expect(Object.keys(array)).toEqual(["0", "1", "2", "4", "5", "6", "7"]);
    array.push(8);
    expect(array.pop()).toBe(8);
    expect(Reflect.deleteProperty(array, "3")).toBeFalse();
});

test("enumerating own properties lists indices before names and skips holes", () => {
    for (const object of [[], {}]) {
        object.z = "first";
        object[42] = "answer";
        object[1] = undefined;
        object[Symbol()] = "symbol";
        object.a = "last";
        expect(Object.keys(object)).toEqual(["1", "42", "z", "a"]);
        expect(Object.values(object)).toEqual([undefined, "answer", "first", "last"]);

        object[4294967294] = "far";
        expect(Object.entries(object)).toEqual([
            ["1", undefined],
            ["42", "answer"],
            ["4294967294", "far"],
            ["z", "first"],
            ["a", "last"],
        ]);
        Object.defineProperty(object, 42, { enumerable: false });
        expect(Object.keys(object)).toEqual(["1", "4294967294", "z", "a"]);
    }
});

test("array length follows indices and comes before other names", () => {
    const symbol = Symbol();
    const array = [1, , 3];
    array[symbol] = true;
    array.name = "array";
    const proxy = new Proxy(array, {});

    expect(Reflect.ownKeys(proxy)).toEqual(["0", "2", "length", "name", symbol]);
    Object.defineProperty(array, 4000000000, { value: 42 });
    const keys = ["0", "2", "4000000000", "length", "name", symbol];
    expect(Reflect.ownKeys(array)).toEqual(keys);
    expect(Reflect.ownKeys(proxy)).toEqual(keys);
});

test("indexed getters can change later properties during enumeration", () => {
    const array = [1, 2, 3];
    array.name = "before";
    Object.defineProperty(array, 0, {
        get() {
            delete array[1];
            array.name = "after";
            return 42;
        },
    });
    expect(Object.keys(array)).toEqual(["0", "1", "2", "name"]);
    expect(array.name).toBe("before");
    expect(Object.entries(array)).toEqual([
        ["0", 42],
        ["2", 3],
        ["name", "after"],
    ]);
});

test("spreading dense elements copies own indices and leaves holes alone", () => {
    const source = [1, , 3];
    source.name = "source";
    Object.setPrototypeOf(source, { 1: "inherited" });

    const copy = { a: 10, b: 20, ...source };
    const merged = { 1: "kept", 2: "old", ...source };
    const { 0: first, ...rest } = source;
    source[2] = 4;
    gc();

    expect(copy).toEqual({ 0: 1, 2: 3, a: 10, b: 20, name: "source" });
    expect(merged).toEqual({ 0: 1, 1: "kept", 2: 3, name: "source" });
    expect(first).toBe(1);
    expect(rest).toEqual({ 2: 3, name: "source" });
});

test("array storage replaced by array operations", () => {
    const array = Array.from({ length: 2000 }, (_, i) => ({ i }));
    gc();
    array.length = 3;
    gc();
    expect(array.map(element => element.i)).toEqual([0, 1, 2]);
    const filled = new Array(1500).fill(null).map((_, i) => [i]);
    gc();
    expect(filled[1499][0]).toBe(1499);
    const args = (function () {
        return arguments;
    })(...filled);
    gc();
    expect(args.length).toBe(1500);
    expect(args[777][0]).toBe(777);
});

test("object literals of every size keep their properties inline and grow beyond them", () => {
    const literals = [];
    for (let round = 0; round < 3; ++round) {
        literals.push({});
        literals.push({ a: 1 });
        literals.push({ a: 1, b: 2, c: 3 });
        literals.push({ a: 1, b: 2, c: 3, d: 4, e: 5 });
        literals.push({ a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7 });
        literals.push({ a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8, i: 9, j: 10, k: 11 });
        literals.push({
            a: 1,
            b: 2,
            c: 3,
            d: 4,
            e: 5,
            f: 6,
            g: 7,
            h: 8,
            i: 9,
            j: 10,
            k: 11,
            l: 12,
            m: 13,
            n: 14,
            o: 15,
        });
        literals.push({
            a: 1,
            b: 2,
            c: 3,
            d: 4,
            e: 5,
            f: 6,
            g: 7,
            h: 8,
            i: 9,
            j: 10,
            k: 11,
            l: 12,
            m: 13,
            n: 14,
            o: 15,
            p: 16,
            q: 17,
            r: 18,
            s: 19,
            t: 20,
        });
    }
    gc();
    for (const literal of literals) {
        const keys = Object.keys(literal);
        keys.forEach((key, index) => expect(literal[key]).toBe(index + 1));
        for (let i = 0; i < 20; ++i) literal["added" + i] = { i };
    }
    gc();
    for (const literal of literals) {
        for (let i = 0; i < 20; ++i) expect(literal["added" + i].i).toBe(i);
        expect(literal.a === undefined || literal.a === 1).toBeTrue();
    }
});

test("strict arguments objects", () => {
    function capture() {
        "use strict";
        return arguments;
    }
    const kept = [];
    for (let i = 0; i < 100; ++i) kept.push(capture({ i }, String(i)));
    gc();
    kept.forEach((args, i) => {
        expect(args.length).toBe(2);
        expect(args[0].i).toBe(i);
        expect(args[1]).toBe(String(i));
        args.extra = i;
        expect(args.extra).toBe(i);
    });
});

test("growing a partly filled array keeps its holes and leaves the new slots empty", () => {
    const arrays = [];
    for (const size of [1, 3, 5, 23, 127, 511, 1023, 1025, 2049]) {
        const array = Array.from({ length: size }, (_, i) => ({ i }));
        const end = size * 2 + 1;
        delete array[size >> 1];
        array[end] = { i: end };
        arrays.push({ array, size, end });
    }

    gc();
    for (const { array, size, end } of arrays) {
        expect(array).toHaveLength(end + 1);
        for (let i = 0; i <= end; ++i) {
            if (i === size >> 1 || (i >= size && i < end)) expect(i in array).toBeFalse();
            else expect(array[i].i).toBe(i);
        }
        array.length = size;
        array.length = end + 1;
        expect(end in array).toBeFalse();
        array.push({ i: end + 1 });
        expect(array[end + 1].i).toBe(end + 1);
    }
});
