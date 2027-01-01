test("Object.create checks prototype identity before reusing a shape", () => {
    const make = new Function("p", "return Object.create(p)");
    const first = { x: 1 };
    const second = { x: 2 };
    jit.prepare(make);
    for (let i = 0; i < 10; ++i) make(first);
    expect(jit.compile(make)).toBe(jit.enabled);
    const child = make(first);
    child.y = 1;
    Object.setPrototypeOf(first, { z: 3 });
    first.x = 4;
    runAfterMovingCollection(() => {
        const other = make(first);
        expect(other).not.toBe(child);
        expect(Object.getPrototypeOf(other)).toBe(first);
        expect(other.x).toBe(4);
        expect(other.y).toBeUndefined();
        expect(other.z).toBe(3);
        if (!jit.forcesExits) expect(jit.exitCount(make)).toBe(0);
        expect(Object.getPrototypeOf(make(second))).toBe(second);
        expect(Object.getPrototypeOf(make(null))).toBeNull();
        expect(() => make(42)).toThrow(TypeError);
    });
});

test("Object.create still evaluates extra arguments", () => {
    function make(p, counter) {
        return Object.create(p, undefined, ++counter.calls);
    }
    const p = {};
    const counter = { calls: 0 };
    jit.prepare(make);
    for (let i = 0; i < 10; ++i) make(p, counter);
    expect(jit.compile(make)).toBe(jit.enabled);
    expect(Object.getPrototypeOf(make(p, counter))).toBe(p);
    expect(counter.calls).toBe(11);
});
