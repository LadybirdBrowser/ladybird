test("basic functionality", () => {
    const localSym = Symbol("foo");
    const globalSym = Symbol.for("foo");

    expect(localSym).not.toBe(globalSym);
    expect(localSym).not.toBe(Symbol("foo"));
    expect(globalSym).not.toBe(Symbol("foo"));
    expect(globalSym).toBe(Symbol.for("foo"));
    expect(localSym.toString()).toBe("Symbol(foo)");
    expect(globalSym.toString()).toBe("Symbol(foo)");

    expect(Symbol.for(1).description).toBe("1");
    expect(Symbol.for(true).description).toBe("true");
    expect(Symbol.for({}).description).toBe("[object Object]");
    expect(Symbol.for().description).toBe("undefined");
    expect(Symbol.for(null).description).toBe("null");
});

test("symbol argument throws an error", () => {
    expect(() => {
        Symbol.for(Symbol());
    }).toThrowWithMessage(TypeError, "Cannot convert symbol to string");
});

test("the registry compares code units across string representations and collections", () => {
    const keys = ["", "abc", "héllo", "a\0b", "雪", "🌿", "\ud800", "repeated description ".repeat(20)];
    const symbols = keys.map(key => Symbol.for(key));
    for (let i = 0; i < 500; ++i) Symbol.for("another-key-" + i);
    gc();
    keys.forEach((key, index) => {
        const substring = ("\u2603" + key + "!").slice(1, -1);
        expect(Symbol.for(substring)).toBe(symbols[index]);
        expect(Symbol.keyFor(symbols[index])).toBe(key);
        expect(Symbol.for(key + "\0")).not.toBe(symbols[index]);
    });
});
