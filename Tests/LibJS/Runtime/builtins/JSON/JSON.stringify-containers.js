test("integers", () => {
    const numbers = [
        0, 7, 10, 42, 99, 100, 101, 999, 1000, 12345, 99999, 100000, 2147483647, -1, -10, -99, -100, -2147483648,
    ];
    expect(JSON.stringify(numbers)).toBe(
        "[0,7,10,42,99,100,101,999,1000,12345,99999,100000,2147483647,-1,-10,-99,-100,-2147483648]"
    );
    expect(JSON.stringify({ a: 100, b: -7 })).toBe('{"a":100,"b":-7}');
});

test("arrays of primitives", () => {
    const array = [1, -0, 1.5, NaN, Infinity, "x", 'q"q', "back\\slash", "\n", true, false, null, undefined];
    expect(JSON.stringify(array)).toBe('[1,0,1.5,null,null,"x","q\\"q","back\\\\slash","\\n",true,false,null,null]');
    expect(JSON.stringify([() => {}, Symbol("s")])).toBe("[null,null]");
    expect(JSON.stringify([[], [[]], [1, [2, [3]]], {}])).toBe("[[],[[]],[1,[2,[3]]],{}]");
});

test("a character that needs escaping at every position of strings of every short length", () => {
    for (let length = 1; length <= 40; ++length) {
        for (let position = 0; position < length; ++position) {
            for (const special of ['"', "\\", "\n", "\u001f"]) {
                const string = "a".repeat(position) + special + "b".repeat(length - position - 1);
                const escaped = { '"': '\\"', "\\": "\\\\", "\n": "\\n", "\u001f": "\\u001f" }[special];
                const expected = '"' + "a".repeat(position) + escaped + "b".repeat(length - position - 1) + '"';
                expect(JSON.stringify(string)).toBe(expected);
                expect(JSON.stringify([string])).toBe("[" + expected + "]");
                expect(JSON.stringify({ k: string })).toBe('{"k":' + expected + "}");
            }
        }
        const plain = " ~".repeat(length).slice(0, length);
        expect(JSON.stringify(plain)).toBe('"' + plain + '"');
    }
});

test("indentation of nested objects and arrays", () => {
    const value = { a: 1, b: [1, "x", { c: null, d: [] }, []], e: {}, f: { g: undefined }, h: [[2]] };
    expect(JSON.stringify(value, null, 2)).toBe(
        '{\n  "a": 1,\n  "b": [\n    1,\n    "x",\n    {\n      "c": null,\n      "d": []\n    },\n    []\n  ],\n' +
            '  "e": {},\n  "f": {},\n  "h": [\n    [\n      2\n    ]\n  ]\n}'
    );
    expect(JSON.stringify([{ a: 1 }, { b: "q" }], null, "--")).toBe(
        '[\n--{\n----"a": 1\n--},\n--{\n----"b": "q"\n--}\n]'
    );
    expect(JSON.stringify({ a: undefined, b: () => {} }, null, 2)).toBe("{}");
});

test("the same object twice is not a cycle", () => {
    const shared = { x: [1] };
    expect(JSON.stringify([shared, shared, { a: shared, b: shared }])).toBe(
        '[{"x":[1]},{"x":[1]},{"a":{"x":[1]},"b":{"x":[1]}}]'
    );

    let deep = { leaf: true };
    for (let i = 0; i < 300; ++i) deep = i % 2 ? { child: deep, list: [i, [shared]] } : [deep, shared];
    const text = JSON.stringify([deep, deep]);
    expect(JSON.stringify(JSON.parse(text))).toBe(text);
});

test("cycles throw before any code runs a second time", () => {
    const object = { list: [1, { inner: {} }] };
    object.list[1].inner.back = object;
    expect(() => JSON.stringify(object)).toThrow(TypeError);

    const array = [];
    array.push([[array]]);
    expect(() => JSON.stringify(array)).toThrow(TypeError);

    let calls = 0;
    const withToJSON = {
        first: {
            toJSON() {
                ++calls;
                return 1;
            },
        },
    };
    withToJSON.self = { wrapper: [withToJSON] };
    expect(() => JSON.stringify(withToJSON)).toThrow(TypeError);
    expect(calls).toBe(1);

    let getterCalls = 0;
    const withGetter = { plain: 1 };
    Object.defineProperty(withGetter, "getter", {
        enumerable: true,
        get() {
            ++getterCalls;
            return 2;
        },
    });
    withGetter.self = [{ again: withGetter }];
    expect(() => JSON.stringify(withGetter)).toThrow(TypeError);
    expect(getterCalls).toBe(1);

    // A cycle that is longer than the number of objects that may wait for their cycle check.
    const first = {};
    let last = first;
    const append = (container, value) => {
        if (Array.isArray(container)) container.push(value);
        else container.next = value;
    };
    for (let i = 0; i < 200; ++i) {
        const next = i % 3 ? {} : [];
        append(last, next);
        last = next;
    }
    expect(JSON.stringify(first).length).toBeGreaterThan(200);
    append(last, first);
    expect(() => JSON.stringify(first)).toThrow(TypeError);
    expect(() => JSON.stringify(first, null, 1)).toThrow(TypeError);
});

test("an array that a toJSON method changes", () => {
    const shrinking = [0, 1, 2, 3];
    shrinking[0] = {
        toJSON() {
            shrinking.length = 2;
            return "shrunk";
        },
    };
    expect(JSON.stringify(shrinking)).toBe('["shrunk",1,null,null]');

    const growing = [0, 1, 2];
    growing[0] = {
        toJSON() {
            growing.push("more");
            growing[1] = { late: true };
            return "grew";
        },
    };
    expect(JSON.stringify(growing)).toBe('["grew",{"late":true},2]');

    const holey = [0, 1, 2];
    holey[0] = {
        toJSON() {
            delete holey[1];
            return "holey";
        },
    };
    expect(JSON.stringify(holey)).toBe('["holey",null,2]');
});

test("a cycle that code hides after it made it", () => {
    const array = [];
    let calls = 0;
    array.push({
        toJSON() {
            calls++;
            array[0] = 1;
            return array;
        },
    });
    expect(() => JSON.stringify(array)).toThrow(TypeError);
    expect(calls).toBe(1);
    expect(array[0]).toBe(1);

    const object = {};
    Object.defineProperty(object, "self", {
        enumerable: true,
        configurable: true,
        get() {
            Object.defineProperty(object, "self", { value: 1, enumerable: true });
            return object;
        },
    });
    expect(() => JSON.stringify(object)).toThrow(TypeError);
    expect(object.self).toBe(1);

    const outer = [1];
    const inner = {
        get outer() {
            Object.defineProperty(inner, "outer", { value: 2, enumerable: true });
            return outer;
        },
    };
    outer.push(inner);
    expect(() => JSON.stringify(outer)).toThrow(TypeError);

    const fresh = [
        {
            toJSON() {
                return [1, 2];
            },
        },
        { nested: [3] },
    ];
    expect(JSON.stringify(fresh)).toBe('[[1,2],{"nested":[3]}]');
});

test("a cycle after a long string", () => {
    const array = ["x".repeat(200000)];
    array.push(array);
    expect(() => JSON.stringify(array)).toThrow(TypeError);
});
