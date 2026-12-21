describe("a function in the body", () => {
    test("with eval in the parameters", () => {
        function f(a = eval("var g = 1; g"), getG = () => g) {
            function g() {
                return 2;
            }
            return [a, getG(), (() => g())()];
        }
        expect(f()).toEqual([1, 1, 2]);
    });

    test("with eval in the body", () => {
        function f(a = 1, getA = () => a) {
            let b = 2;
            function g() {
                return a + b;
            }
            eval("b = 3");
            return [getA(), (() => g())()];
        }
        expect(f()).toEqual([1, 4]);
    });
});

describe("a function in a block", () => {
    test("in environments of loops and catch clauses", () => {
        function f() {
            for (let i = 0; i < 2; ++i) {
                const getI = () => i;
                try {
                    throw getI;
                } catch (e) {
                    const getError = () => e;
                    function g() {
                        return [i, getError()()];
                    }
                }
            }
            return (() => g())();
        }
        expect(f()).toEqual([1, 1]);
    });

    test("in with", () => {
        function f(object) {
            with (object) {
                let a = 1;
                {
                    let b = 2;
                    function g() {
                        return a + b;
                    }
                }
            }
            return (() => g())();
        }
        const object = { g: "object", a: 10, b: 10 };
        expect(f(object)).toBe(3);
        expect(object.g).toBe("object");
    });

    test("with eval in the parameters", () => {
        function f(a = eval("var g = 1; g"), getG = () => g) {
            {
                function g() {
                    return 2;
                }
            }
            return [a, typeof getG(), (() => g())()];
        }
        expect(f()).toEqual([1, "number", 2]);
    });

    test("with eval in the body", () => {
        function f() {
            eval("var a = 1");
            {
                let b = 2;
                function g() {
                    return a + b;
                }
            }
            return (() => g())();
        }
        expect(f()).toBe(3);
    });

    test("in a generator", () => {
        function* f(a = 1, getA = () => a) {
            {
                const b = yield;
                function g() {
                    return a + b;
                }
            }
            yield [getA(), (() => g())()];
        }
        const iterator = f();
        iterator.next();
        expect(iterator.next(2).value).toEqual([1, 3]);
    });
});

test("many captured function declarations retain distinct bindings", () => {
    const declarations = Array.from({ length: 300 }, (_, i) => `function f${i}() { return f${(i + 1) % 300}; }`);
    const outer = new Function(`${declarations.join("\n")} function local() { return f0; } return local();`);
    const first = outer();
    let current = first;
    for (let i = 0; i < declarations.length; ++i) {
        expect(current.name).toBe(`f${i}`);
        current = current();
    }
    expect(current).toBe(first);
});
