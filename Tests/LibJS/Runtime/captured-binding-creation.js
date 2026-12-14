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
        var variable;
        return () => [mutable, immutable, variable];`
    );
    for (let i = 0; i < iterations; ++i) expect(create(true, i)()).toEqual([i, i + 1, undefined]);
});

test("var bindings start out undefined", () => {
    function create(value) {
        const read = () => [first, second, third];
        const before = read();
        var first = value;
        var second;
        var third = value + 1;
        return [before, read()];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(create(i)).toEqual([
            [undefined, undefined, undefined],
            [i, undefined, i + 1],
        ]);
    }
});

test("function declarations are initialized in order before the body runs", () => {
    function create(value) {
        const before = [first(), second()];
        var first = value;
        function first() {
            return "replaced";
        }
        function second() {
            return "second";
        }
        function first() {
            return typeof second;
        }
        return () => [before, first, second()];
    }
    for (let i = 0; i < iterations; ++i) expect(create(i)()).toEqual([["function", "second"], i, "second"]);
});

test("var bindings with the name of a parameter start out with its value", () => {
    function withDefault(x = 3) {
        var x;
        return () => x;
    }
    function withClosure(x, read = () => x, write = value => (x = value)) {
        var x;
        const before = x;
        write("parameter");
        x = "var";
        return () => [before, read(), x];
    }
    function withDestructuring({ x }, [y] = [x]) {
        var x, y;
        return () => [x, y];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(withDefault()()).toBe(3);
        expect(withDefault(i)()).toBe(i);
        expect(withClosure(i)()).toEqual([i, "parameter", "var"]);
        expect(withDestructuring({ x: i })()).toEqual([i, i]);
    }
});

test("var bindings next to those that a direct eval creates", () => {
    function create(value, source) {
        var first = value;
        eval(source);
        var second;
        return () => [first, second, typeof added];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(create(i, "")()).toEqual([i, undefined, "undefined"]);
        expect(create(i, "var added = 1; second = 2")()).toEqual([i, 2, "number"]);
    }
});

test("var bindings of a function whose parameters contain a direct eval", () => {
    function create(value, source, read = eval(source)) {
        var added = value;
        return () => [added, read()];
    }
    for (let i = 0; i < iterations; ++i)
        expect(create(i, "var added = 'parameter'; () => added")()).toEqual([i, "parameter"]);
});

test("var bindings declared in a with statement", () => {
    function create(value) {
        const object = { x: "property" };
        with (object) {
            var x = value;
        }
        return () => [x, object.x];
    }
    for (let i = 0; i < iterations; ++i) expect(create(i)()).toEqual([undefined, i]);
});

test("more var bindings than an environment has room for in its cell", () => {
    const names = Array.from({ length: 40 }, (_, i) => `v${i}`);
    const create = new Function("value", `var ${names.join()} = value; return () => [${names.join()}];`);
    for (let i = 0; i < iterations; ++i) {
        const values = create(i)();
        expect(values.slice(0, 39).every(value => value === undefined)).toBeTrue();
        expect(values[39]).toBe(i);
    }
});
