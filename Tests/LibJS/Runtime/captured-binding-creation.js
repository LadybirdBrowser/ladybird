const iterations = 5;

test("bindings of every kind share a layout and have independent values", () => {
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

test("parameter bindings start out with their arguments", () => {
    function create(first, second, third) {
        const before = [first, second, third];
        var variable = first;
        let lexical = second;
        const write = value => (second = value);
        write("written");
        return () => [before, first, second, third, variable, lexical];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(create(i, i + 1)()).toEqual([[i, i + 1, undefined], i, "written", undefined, i, i + 1]);
    }
});

test("parameters of the same name are one binding with the last argument", () => {
    const create = new Function("same", "other", "same", "return () => [same, other];");
    for (let i = 0; i < iterations; ++i) {
        expect(create(i, "other", "last")()).toEqual(["last", "other"]);
        expect(create(i, "other")()).toEqual([undefined, "other"]);
    }
});

test("parameter bindings that the arguments object maps", () => {
    function create(first, second) {
        arguments[0] = "through arguments";
        const write = value => (second = value);
        write("through closure");
        return () => [first, second, arguments[0], arguments[1]];
    }
    const expected = ["through arguments", "through closure", "through arguments", "through closure"];
    for (let i = 0; i < iterations; ++i) expect(create(i, i)()).toEqual(expected);
});

test("parameter bindings that a direct eval sees", () => {
    function create(value, source) {
        eval(source);
        return () => value;
    }
    for (let i = 0; i < iterations; ++i) {
        expect(create(i, "")()).toBe(i);
        expect(create(i, "value = 'eval'")()).toBe("eval");
        expect(create(i, "var value = 'var'")()).toBe("var");
    }
});

test("parameter bindings of a generator", () => {
    function* create(first, second) {
        yield () => [first, second];
        first = second;
        yield () => [first, second];
    }
    for (let i = 0; i < iterations; ++i) {
        const generator = create(i, "second");
        const before = generator.next().value;
        expect(before()).toEqual([i, "second"]);
        expect(generator.next().value()).toEqual(["second", "second"]);
        expect(before()).toEqual(["second", "second"]);
    }
});

test("deleting and recreating an eval binding leaves the static slots intact", () => {
    function create(a) {
        var b;
        let c = 3;
        const read = () => [a, b, c, typeof added];
        eval("var added = 4");
        expect(read()).toEqual([a, undefined, 3, "number"]);
        expect(eval("delete added")).toBeTrue();
        expect(read()).toEqual([a, undefined, 3, "undefined"]);
        eval("var added = 'new'; b = added");
        return read;
    }
    const first = create(1);
    const second = create(2);
    expect(first()).toEqual([1, "new", 3, "string"]);
    expect(second()).toEqual([2, "new", 3, "string"]);
});
