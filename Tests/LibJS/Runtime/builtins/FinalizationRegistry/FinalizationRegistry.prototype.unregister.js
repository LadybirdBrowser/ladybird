test("length is 2", () => {
    expect(FinalizationRegistry.prototype.unregister).toHaveLength(1);
});

test("basic functionality", () => {
    var registry = new FinalizationRegistry(() => {});

    var target1 = {};
    var heldValue1 = {};
    var token1 = {};

    registry.register(target1, heldValue1, token1);

    expect(registry.unregister({})).toBe(false);
    expect(registry.unregister(token1)).toBe(true);
    expect(registry.unregister(token1)).toBe(false);

    var target2 = Symbol("target");
    var heldValue2 = Symbol("heldValue");
    var token2 = Symbol("token");

    registry.register(target2, heldValue2, token2);

    expect(registry.unregister(Symbol("token"))).toBe(false);
    expect(registry.unregister(token2)).toBe(true);
    expect(registry.unregister(token2)).toBe(false);
});

test("unregister repeated tokens across registry growth and compaction", () => {
    const registry = new FinalizationRegistry(() => {});
    const target = {};
    const tokens = Array.from({ length: 128 }, (_, i) => (i % 2 ? Symbol("token") : {}));
    for (const token of tokens) registry.register(target, 1, token);

    expect(registry.unregister(Symbol("token"))).toBeFalse();
    for (const token of tokens) registry.register(target, 2, token);
    for (let i = 0; i < tokens.length; i += 2) {
        expect(registry.unregister(tokens[i])).toBeTrue();
        expect(registry.unregister(tokens[i])).toBeFalse();
    }

    for (const token of tokens) registry.register(target, 3, token);
    for (const token of tokens.reverse()) {
        expect(registry.unregister(token)).toBeTrue();
        expect(registry.unregister(token)).toBeFalse();
    }
});

test("errors", () => {
    var registry = new FinalizationRegistry(() => {});

    expect(() => {
        registry.unregister(5);
    }).toThrowWithMessage(TypeError, "cannot be held weakly");
});
