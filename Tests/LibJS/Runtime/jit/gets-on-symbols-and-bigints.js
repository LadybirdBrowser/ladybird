// The interpreter caches the properties of symbols and BigInts as properties of their prototypes. Compiled code does not
// take these for properties of objects.

function expectNoExits(source, value, expected) {
    const f = new Function("value", source);
    jit.prepare(f);
    for (let i = 0; i < 20; ++i) expect(f(value)).toBe(expected);
    expect(jit.compile(f)).toBe(jit.enabled);
    for (let i = 0; i < 5; ++i) expect(f(value)).toBe(expected);
    if (jit.forcesDiscards) return;
    // NB: Functions without compiled code have an exit count of 0 too.
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) expect(jit.exitCount(f)).toBe(0);
}

test("symbols", () => {
    const symbol = Symbol("name");
    expectNoExits("return value.description;", symbol, "name");
    expectNoExits("return value.toString();", symbol, "Symbol(name)");
    expectNoExits("return value.hasOwnProperty;", symbol, Object.prototype.hasOwnProperty);
    expectNoExits("return value.missing;", symbol, undefined);
});

test("BigInts", () => {
    expectNoExits("return value.toString();", 5n, "5");
    expectNoExits("return value.hasOwnProperty;", 5n, Object.prototype.hasOwnProperty);
    expectNoExits("return value.missing;", 5n, undefined);
});
