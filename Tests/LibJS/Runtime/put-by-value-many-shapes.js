function copyInto(target, source) {
    for (const key in source) target[key] = source[key];
    return target;
}

test("puts of the same names into objects of many shapes", () => {
    for (let round = 0; round < 50; ++round) {
        for (let i = 0; i < 40; ++i) {
            const target = { ["shape" + i]: i };
            copyInto(target, { a: round, b: i });
            copyInto(target, { b: "changed", c: 1 });
            expect(Object.keys(target)).toEqual(["shape" + i, "a", "b", "c"]);
            expect(target.a).toBe(round);
            expect(target.b).toBe("changed");
        }
    }
});

test("setters, read-only properties and frozen objects", () => {
    const seen = [];
    const prototype = {
        set a(value) {
            seen.push(value);
        },
    };
    for (let i = 0; i < 100; ++i) copyInto(Object.create(prototype), { a: i, b: i });
    expect(seen).toHaveLength(100);
    expect(seen[99]).toBe(99);

    const readOnly = Object.defineProperty({}, "a", { value: 1 });
    for (let i = 0; i < 100; ++i) {
        expect(copyInto(Object.create(readOnly), { a: 2 }).a).toBe(1);
        expect(copyInto(Object.freeze({ a: 1 }), { a: 2, b: 2 })).toEqual({ a: 1 });
    }
});

test("a setter that the prototype gets later", () => {
    const prototype = {};
    const put = (object, key) => (object[key] = 1);
    for (let i = 0; i < 100; ++i) {
        const object = Object.create(prototype);
        put(object, "late" + (i % 3));
        expect(Object.keys(object)).toHaveLength(1);
    }
    let calls = 0;
    Object.defineProperty(prototype, "late1", { set: () => ++calls });
    for (let i = 0; i < 10; ++i) {
        const object = Object.create(prototype);
        put(object, "late1");
        expect(Object.keys(object)).toHaveLength(0);
    }
    expect(calls).toBe(10);
});
