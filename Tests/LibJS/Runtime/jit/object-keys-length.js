test("Object.keys length counts enumerable own strings and follows changes", () => {
    // NB: Each LIBJS_TEST_REPEAT iteration needs fresh code. The later calls deliberately cause exits.
    const count = new Function("object", "return Object.keys(object).length;");
    const object = {
        a: 1,
        get b() {
            throw new Error("unexpected property read");
        },
        [Symbol()]: 2,
    };
    jit.prepare(count);
    for (let i = 0; i < 10; ++i) count(object);
    expect(jit.compile(count)).toBe(jit.enabled);
    expect(count(object)).toBe(2);
    expect(jit.exitCount(count)).toBe(0);
    Object.defineProperty(object, "a", { enumerable: false });
    expect(count(object)).toBe(1);
    object[5] = 3;
    expect(count(object)).toBe(2);
    expect(count("abc")).toBe(3);
    expect(() => count(null)).toThrow(TypeError);
});

test("comparing lengths preserves the order of ownKeys and a length getter", () => {
    const compare = new Function("o", "a", "const keys = Object.keys(o); return a.length === keys.length;");
    const object = { a: 1, b: 2 };
    jit.prepare(compare);
    for (let i = 0; i < 10; ++i) compare(object, []);
    expect(jit.compile(compare)).toBe(jit.enabled);
    expect(compare(object, [0, 0])).toBeTrue();
    expect(jit.exitCount(compare)).toBe(0);
    let calls = "";
    const other = {
        get length() {
            calls += "L";
            delete object.b;
            return 2;
        },
    };
    expect(compare(object, other)).toBeTrue();
    const proxy = new Proxy(object, {
        ownKeys() {
            calls += "K";
            return ["a"];
        },
    });
    expect(compare(proxy, other)).toBeFalse();
    expect(calls).toBe("LKL");
});

test("Object.keys still returns a fresh array when it is used after a length read", () => {
    function names(object) {
        const keys = Object.keys(object);
        return keys.length ? keys : null;
    }
    const object = { a: 1, b: 2 };
    jit.prepare(names);
    for (let i = 0; i < 10; ++i) names(object);
    expect(jit.compile(names)).toBe(jit.enabled);
    names(object)[0] = "changed";
    expect(names(object)).toEqual(["a", "b"]);
    expect(names({})).toBeNull();
});

test("Object.keys length falls back before calling proxy traps", () => {
    function count(object) {
        return Object.keys(object).length;
    }
    const object = { a: 1 };
    jit.prepare(count);
    for (let i = 0; i < 10; ++i) count(object);
    expect(jit.compile(count)).toBe(jit.enabled);
    let calls = 0;
    const proxy = new Proxy(object, {
        ownKeys() {
            ++calls;
            throw new RangeError();
        },
    });
    expect(() => count(proxy)).toThrow(RangeError);
    expect(calls).toBe(1);
});
