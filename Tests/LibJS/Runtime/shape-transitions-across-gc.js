test("objects built by a constructor keep their shape across garbage collection", () => {
    function Point(x, y) {
        this.x = x;
        this.y = y;
        this.z = x + y;
    }
    const kept = new Point(1, 2);
    // Only `kept` uses the Point shapes; the shapes it went through while being built are referenced by nothing else.
    for (let i = 0; i < 1000; ++i) new Point(3, 4);
    gc();
    gc();
    expect(haveSameShape(new Point(3, 4), kept)).toBeTrue();
});

test("objects built by a literal and additions keep their shape across garbage collection", () => {
    const build = () => {
        const object = {};
        object.first = 1;
        object.second = 2;
        delete object.second;
        object.third = 3;
        return object;
    };
    const kept = build();
    gc();
    gc();
    expect(haveSameShape(build(), kept)).toBeTrue();
});

test("transition chains that no object uses are collected", () => {
    evaluateSource(`
        var __shapeChainPrototype = {};
        var __shapeChainObject = Object.create(__shapeChainPrototype);
        __shapeChainObject.a = 1;
        __shapeChainObject.b = 2;
    `);
    const registry = new FinalizationRegistry(() => {});
    registry.register(globalThis.__shapeChainPrototype, "prototype");
    markAsGarbage("__shapeChainPrototype");
    markAsGarbage("__shapeChainObject");
    gc();

    // The shapes of the object keep its prototype alive, so the prototype dies only if its shapes do.
    let collected = false;
    cleanupFinalizationRegistry(registry, () => {
        collected = true;
    });
    expect(collected).toBeTrue();
});

test("haveSameShape() needs objects", () => {
    expect(() => haveSameShape({}, 1)).toThrowWithMessage(TypeError, "1 is not an object");
    expect(haveSameShape({ a: 1 }, { a: 2 })).toBeTrue();
    expect(haveSameShape({ a: 1 }, { b: 2 })).toBeFalse();
});

test("an object that changes its prototype does not keep its old prototypes alive", () => {
    evaluateSource(`
        var __changingPrototypeObject = {};
        var __replacedPrototype = {};
        Object.setPrototypeOf(__changingPrototypeObject, __replacedPrototype);
        Object.setPrototypeOf(__changingPrototypeObject, {});
    `);
    const registry = new FinalizationRegistry(() => {});
    registry.register(globalThis.__replacedPrototype, "replaced prototype");
    markAsGarbage("__replacedPrototype");
    gc();

    let collected = false;
    cleanupFinalizationRegistry(registry, () => {
        collected = true;
    });
    expect(collected).toBeTrue();
});

test("a shared descriptor array still finds every key after branching and deleting properties", () => {
    const symbol = Symbol("key");
    const build = () => ({ a: 1, [symbol]: 2 });
    const first = build();
    const second = build();
    for (let i = 0; i < 40; ++i) first["key" + i] = i;
    second.other = 3;
    delete first.key5;
    gc();

    expect(second[symbol]).toBe(2);
    expect(second.other).toBe(3);
    expect("key6" in second).toBeFalse();
    expect("other" in first).toBeFalse();
    expect("key5" in first).toBeFalse();
    for (let i = 0; i < 40; ++i) {
        if (i !== 5) expect(first["key" + i]).toBe(i);
    }
    first.key5 = 55;
    expect(first.key5).toBe(55);
});

test("weak transitions do not keep discarded symbol keys alive", () => {
    const registry = new FinalizationRegistry(() => {});
    const keep = {};
    const symbol = Symbol("name");
    keep[symbol] = 42;

    for (let i = 0; i < 256; ++i) {
        const key = Symbol("name");
        const object = {};
        object[key] = i;
        registry.register(key, i);
    }
    gc();
    let collected = 0;
    cleanupFinalizationRegistry(registry, () => ++collected);
    expect(collected).toBeGreaterThan(0);

    const other = {};
    other[symbol] = 23;
    expect(haveSameShape(keep, other)).toBeTrue();
    expect(other[symbol]).toBe(23);
});

test("branching transitions preserve live keys, attributes and prototypes while growing", () => {
    function make(prototype, key, value, enumerable) {
        const object = Object.create(prototype);
        object.first = 0;
        object[key] = value;
        Object.defineProperty(object, key, { enumerable });
        delete object.first;
        return object;
    }

    const prototype = {};
    const keys = [Symbol("same"), Symbol("same"), "123456a", "👋 a long name"];
    const objects = keys.map((key, index) => make(prototype, key, index, false));
    for (let round = 0; round < 4; ++round) {
        for (let i = 0; i < 128; ++i) {
            make(prototype, Symbol("same"), i, true);
            make({}, "other" + i, i, false);
        }
        gc();
        for (const [index, key] of keys.entries()) {
            const object = make(prototype, key, round, false);
            expect(haveSameShape(object, objects[index])).toBeTrue();
            expect(Object.getPrototypeOf(object)).toBe(prototype);
            expect(Reflect.ownKeys(object)).toEqual([key]);
            expect(object[key]).toBe(round);
            expect(Object.keys(object)).toEqual([]);
            expect(Object.keys(make(prototype, key, index, true))).toEqual(typeof key === "string" ? [key] : []);
        }
    }
});

test("pruning dead prototype children preserves invalidation of live descendants", () => {
    const root = {};
    const leaf = Object.create(Object.create(root));
    function read() {
        return leaf.value;
    }

    for (let round = 0; round < 4; ++round) {
        expect(read()).toBeUndefined();
        for (let i = 0; i < 256; ++i) Object.create(Object.create(root));
        gc();
    }
    root.value = 42;
    expect(read()).toBe(42);
});
