// Compiled code takes the methods strings and numbers find in their prototypes as constants. Other receivers and
// replaced methods must still see what a lookup would.

test("a method of strings is looked up again for other receivers", () => {
    function code(value) {
        return value.charCodeAt(0);
    }
    jit.prepare(code);
    for (let i = 0; i < 20; ++i) expect(code("a")).toBe(97);
    jit.compile(code);
    expect(code("b")).toBe(98);
    expect(code({ charCodeAt: () => 7 })).toBe(7);
    expect(code(new String("c"))).toBe(99);
    expect(() => code(1)).toThrow(TypeError);
    expect(code("d")).toBe(100);
});

test("replacing a method of String.prototype reaches compiled code", () => {
    function upper(value) {
        return value.toUpperCase();
    }
    jit.prepare(upper);
    for (let i = 0; i < 20; ++i) expect(upper("a")).toBe("A");
    jit.compile(upper);
    expect(upper("b")).toBe("B");
    const original = String.prototype.toUpperCase;
    String.prototype.toUpperCase = function () {
        return "replaced";
    };
    try {
        expect(upper("c")).toBe("replaced");
    } finally {
        String.prototype.toUpperCase = original;
    }
    expect(upper("d")).toBe("D");
});

test("deleting a method of String.prototype reaches compiled code", () => {
    String.prototype.methodForJitTest = function () {
        return 1;
    };
    function call(value) {
        return value.methodForJitTest();
    }
    jit.prepare(call);
    for (let i = 0; i < 20; ++i) expect(call("a")).toBe(1);
    jit.compile(call);
    expect(call("b")).toBe(1);
    delete String.prototype.methodForJitTest;
    expect(() => call("c")).toThrow(TypeError);
});

test("a method of numbers is looked up again for other receivers and after it is replaced", () => {
    function fixed(value) {
        return value.toFixed(1);
    }
    jit.prepare(fixed);
    for (let i = 0; i < 20; ++i) expect(fixed(i + 0.25)).toBe((i + 0.25).toFixed(1));
    jit.compile(fixed);
    expect(fixed(2)).toBe("2.0");
    expect(fixed(2.25)).toBe("2.3");
    const original = Number.prototype.toFixed;
    Number.prototype.toFixed = function () {
        return "replaced";
    };
    try {
        expect(fixed(3)).toBe("replaced");
    } finally {
        Number.prototype.toFixed = original;
    }
    expect(fixed(4)).toBe("4.0");
    expect(fixed({ toFixed: () => "object" })).toBe("object");
    expect(() => fixed("1")).toThrow(TypeError);
    expect(fixed(5)).toBe("5.0");
});
