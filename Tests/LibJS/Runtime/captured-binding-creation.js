const iterations = 5;

test("bindings of every kind, created again with the shape of the first environment", () => {
    function create(value) {
        let mutable = value;
        const immutable = value + 1;
        class Class {}
        return {
            values: () => [mutable, immutable, Class.name],
            assignMutable: () => (mutable = -1),
            assignImmutable: () => (immutable = -1),
        };
    }
    for (let i = 0; i < iterations; ++i) {
        const closures = create(i);
        expect(closures.values()).toEqual([i, i + 1, "Class"]);
        closures.assignMutable();
        expect(closures.assignImmutable).toThrow(TypeError);
        expect(closures.values()).toEqual([-1, i + 1, "Class"]);
    }
});

test("bindings of strict mode code", () => {
    function create(value) {
        "use strict";
        let mutable = value;
        const immutable = value + 1;
        return [() => ++mutable + immutable, () => (immutable = 0)];
    }
    for (let i = 0; i < iterations; ++i) {
        const [read, assign] = create(i);
        expect(read()).toBe(2 * i + 2);
        expect(assign).toThrow(TypeError);
    }
});

test("bindings stay uninitialized until their declaration", () => {
    function create() {
        const read = () => later;
        expect(read).toThrow(ReferenceError);
        let later = 1;
        return read();
    }
    for (let i = 0; i < iterations; ++i) expect(create()).toBe(1);
});

test("bindings of a function with more names than an instruction field can index", () => {
    let names = "x;";
    for (let i = 0; i < 16; ++i) names = names.replaceAll("x", "x0") + names.replaceAll("x", "x1");
    const create = new Function(
        "skipped",
        "value",
        `if (!skipped) { ${names} }
        let mutable = value;
        const immutable = value + 1;
        return () => [mutable, immutable];`
    );
    for (let i = 0; i < iterations; ++i) expect(create(true, i)()).toEqual([i, i + 1]);
});
