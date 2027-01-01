test("Object.keys returns independent arrays and falls back before observing a proxy", () => {
    function keys(object) {
        return Object.keys(object);
    }
    const object = {
        a: 1,
        get b() {
            throw new Error("unexpected property read");
        },
        [Symbol()]: 2,
    };
    jit.prepare(keys);
    for (let i = 0; i < 10; ++i) keys(object);
    expect(jit.compile(keys)).toBe(jit.enabled);

    const first = keys(object);
    const second = keys(object);
    first[0] = "changed";
    expect(second).toEqual(["a", "b"]);
    expect(keys(object)).toEqual(["a", "b"]);
    expect(jit.exitCount(keys)).toBe(0);
    Object.defineProperty(object, "a", { enumerable: false });
    expect(keys(object)).toEqual(["b"]);
    object[5] = 3;
    expect(keys(object)).toEqual(["5", "b"]);

    let calls = 0;
    const proxy = new Proxy(object, {
        ownKeys() {
            ++calls;
            return ["b"];
        },
    });
    expect(keys(proxy)).toEqual(["b"]);
    expect(calls).toBe(1);
    expect(keys("ab")).toEqual(["0", "1"]);
    expect(() => keys(null)).toThrow(TypeError);
});

test("compiled key lists keep their storage through a moving collection", () => {
    const list = new Function("object", "return Object.keys(object);");
    const source = {};
    for (let i = 0; i < 80; ++i) source["long key " + i] = i;
    jit.prepare(list);
    for (let i = 0; i < 10; ++i) list(source);
    expect(jit.compile(list)).toBe(jit.enabled);

    const saved = list(source);
    const exits = jit.exitCount(list);
    runAfterMovingCollection(() => {
        const keys = list(source);
        keys[0] = 123;
        expect(saved[0]).toBe("long key 0");
        expect(keys[79]).toBe("long key 79");
        expect(list(source)).toEqual(saved);
        if (!jit.forcesExits) {
            expect(jit.isCompiled(list)).toBe(jit.enabled);
            expect(jit.exitCount(list)).toBe(exits);
        }
    });
});
