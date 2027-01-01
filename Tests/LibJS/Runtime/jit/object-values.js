test("Object.values reads the current data and skips non-enumerable properties and symbols", () => {
    function values(o) {
        return Object.values(o);
    }
    const object = { a: 1, hidden: 2, [Symbol()]: 3, b: 4 };
    Object.defineProperty(object, "hidden", { enumerable: false });
    jit.prepare(values);
    for (let i = 0; i < 10; ++i) values(object);
    expect(jit.compile(values)).toBe(jit.enabled);
    const first = values(object);
    object.b = undefined;
    expect(values(object)).toEqual([1, undefined]);
    expect(first).toEqual([1, 4]);
    expect(jit.exitCount(values)).toBe(0);
    object[0] = 5;
    expect(values(object)).toEqual([5, 1, undefined]);
});

test("Object.values still calls a replacement getter, including when only the length is used", () => {
    for (const expression of ["Object.values(o)", "Object.values(o).length"]) {
        const values = new Function("o", "return " + expression);
        const object = { a: 1, b: 2, c: 3 };
        // A non-writable data property can become an accessor on the same shape.
        Object.defineProperty(object, "b", { writable: false });
        jit.prepare(values);
        for (let i = 0; i < 10; ++i) values(object);
        expect(jit.compile(values)).toBe(jit.enabled);
        let calls = 0;
        Object.defineProperty(object, "b", {
            get() {
                ++calls;
                delete this.c;
                return 42;
            },
        });
        expect(values(object)).toEqual(expression.endsWith(".length") ? 2 : [1, 42]);
        expect(calls).toBe(1);
    }
});
