test("compiled Object.entries creates fresh pairs with current values after collection", () => {
    const entries = new Function("o", "return Object.entries(o)");
    const object = { first: {}, [Symbol()]: 3, last: [] };
    jit.prepare(entries);
    for (let i = 0; i < 10; ++i) entries(object);
    expect(jit.compile(entries)).toBe(jit.enabled);

    const saved = entries(object);
    const original = object.first;
    object.first = {};
    runAfterMovingCollection(() => {
        const result = entries(object);
        expect(result).toEqual([
            ["first", object.first],
            ["last", object.last],
        ]);
        expect(result[0][1]).toBe(object.first);
        expect(result[1][1]).toBe(object.last);
        result[1][0] = "changed";
        expect(saved[0][1]).toBe(original);
        expect(saved[1][0]).toBe("last");
        expect(entries(object)[1][0]).toBe("last");
        if (!jit.forcesExits) expect(jit.exitCount(entries)).toBe(0);
    });
});

test("Object.entries observes a later accessor replacing a data property", () => {
    for (const expression of ["Object.entries(o)", "Object.entries(o).length"]) {
        const entries = new Function("o", "return " + expression);
        const object = { first: 1, second: 2 };
        // A non-writable data property can become an accessor on the same shape.
        Object.defineProperty(object, "second", { writable: false });
        jit.prepare(entries);
        for (let i = 0; i < 10; ++i) entries(object);
        expect(jit.compile(entries)).toBe(jit.enabled);
        let calls = 0;
        Object.defineProperty(object, "second", {
            get() {
                ++calls;
                throw new RangeError();
            },
        });
        expect(() => entries(object)).toThrow(RangeError);
        expect(calls).toBe(1);
    }
});
