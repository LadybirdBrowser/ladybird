// The caller stays in the interpreter even when the harness repeats the test.
// A new frame on a slow path can still start in its own compiled code.
test("a cached property read enters the getter's compiled code", () => {
    const read = new Function("object", "return object.value;");
    const get = new Function("return jit.inCompiledCode();");
    const object = Object.defineProperty({}, "value", { get });
    jit.neverCompile(read);
    jit.prepare(get);
    get();
    expect(read(object)).toBeFalse();
    expect(jit.compile(get)).toBe(jit.enabled);
    const result = read(object);
    if (!jit.forcesExits) expect(result).toBe(jit.enabled);
    // The getter is now also known to the property cache.
    const cached = read(object);
    if (!jit.forcesExits) expect(cached).toBe(jit.enabled);
    jit.neverCompile(get);
    expect(read(object)).toBeFalse();
});

test("an interpreted caller enters the compiled constructor and keeps its receiver", () => {
    const construct = new Function("Constructor", "error", "return new Constructor(error);");
    const constructor = new Function("error", "if (error) throw error; this.compiled = jit.inCompiledCode();");
    jit.neverCompile(construct);
    jit.prepare(constructor);
    expect(construct(constructor).compiled).toBeFalse();
    expect(jit.compile(constructor)).toBe(jit.enabled);
    const result = construct(constructor);
    expect(result).toBeInstanceOf(constructor);
    if (!jit.forcesExits) expect(result.compiled).toBe(jit.enabled);
    expect(() => construct(constructor, new Error("failed"))).toThrowWithMessage(Error, "failed");
    expect(construct(constructor)).toBeInstanceOf(constructor);
});

test("an interpreted super call enters the compiled base constructor", () => {
    const Base = new Function("value", "this.compiled = jit.inCompiledCode(); this.value = value;");
    class Forwarded extends Base {}
    class Explicit extends Base {
        constructor(value) {
            super(value);
        }
    }

    for (const Derived of [Forwarded, Explicit]) {
        jit.neverCompile(Derived);
        jit.prepare(Base);
        expect(new Derived(1).compiled).toBeFalse();
        expect(jit.compile(Base)).toBe(jit.enabled);
        const result = new Derived(2);
        expect(result).toBeInstanceOf(Derived);
        expect(result.value).toBe(2);
        if (!jit.forcesExits) expect(result.compiled).toBe(jit.enabled);
        jit.discard(Base);
    }
});
