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

// NB: Functions without compiled code have an exit count of 0 too.
function expectNoExits(f) {
    if (jit.forcesDiscards) return;
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) expect(jit.exitCount(f)).toBe(0);
}

test("methods read from String.prototype and Number.prototype themselves do not exit", () => {
    // NB: Repeats of this test get functions of their own, without the code and exits of earlier ones.
    const slice = new Function("value", "return String.prototype.slice.call(value, 1);");
    const toString = new Function("value", "return Number.prototype.toString.call(value);");
    for (const [f, argument, result] of [
        [slice, "abc", "bc"],
        [toString, 5, "5"],
    ]) {
        jit.prepare(f);
        for (let i = 0; i < 20; ++i) expect(f(argument)).toBe(result);
        expect(jit.compile(f)).toBe(jit.enabled);
        for (let i = 0; i < 5; ++i) expect(f(argument)).toBe(result);
        expectNoExits(f);
    }
    // A lookup on the prototype does not hide the strings that come after it, for methods and getters.
    Object.defineProperty(String.prototype, "getterForJitTest", { get: () => "abc", configurable: true });
    for (const source of ["return value.slice(0);", "return value.getterForJitTest;"]) {
        const f = new Function("value", source);
        jit.prepare(f);
        expect(() => f(String.prototype)).not.toThrow();
        for (let i = 0; i < 20; ++i) expect(f("abc")).toBe("abc");
        expect(jit.compile(f)).toBe(jit.enabled);
        for (let i = 0; i < 5; ++i) expect(f("abc")).toBe("abc");
        expectNoExits(f);
    }
    delete String.prototype.getterForJitTest;
    const original = String.prototype.slice;
    String.prototype.slice = function () {
        return "replaced";
    };
    try {
        expect(slice("abc")).toBe("replaced");
    } finally {
        String.prototype.slice = original;
    }
    expect(slice("abc")).toBe("bc");
});
