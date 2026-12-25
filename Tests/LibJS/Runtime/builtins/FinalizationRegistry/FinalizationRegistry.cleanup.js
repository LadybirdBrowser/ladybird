test("cleanupSome is not exposed", () => {
    expect(FinalizationRegistry.prototype.cleanupSome).toBeUndefined();
});

test("basic functionality", () => {
    var registry = new FinalizationRegistry(() => {});

    var count = 0;
    var increment = () => {
        count++;
    };

    cleanupFinalizationRegistry(registry, increment);

    expect(count).toBe(0);

    evaluateSource("var __finalizationRegistryTarget = {};");
    registry.register(globalThis.__finalizationRegistryTarget, {});
    markAsGarbage("__finalizationRegistryTarget");
    gc();

    cleanupFinalizationRegistry(registry, increment);

    expect(count).toBe(1);
});

test("callback can unregister the next record after the current record dies", () => {
    var token2 = {};
    var heldValues = [];
    var registry = new FinalizationRegistry(held => {
        heldValues.push(held);
        if (held === "first") expect(registry.unregister(token2)).toBeTrue();
    });

    evaluateSource("var __finalizationRegistryFirst = {};");
    evaluateSource("var __finalizationRegistrySecond = {};");
    registry.register(globalThis.__finalizationRegistryFirst, "first");
    registry.register(globalThis.__finalizationRegistrySecond, "second", token2);
    markAsGarbage("__finalizationRegistryFirst");
    markAsGarbage("__finalizationRegistrySecond");
    gc();

    cleanupFinalizationRegistry(registry);

    expect(heldValues).toEqual(["first"]);
    expect(registry.unregister(token2)).toBeFalse();
});

test("cleanup can process multiple dead records from one garbage collection", () => {
    var heldValues = [];
    var registry = new FinalizationRegistry(value => {
        heldValues.push(value);
    });

    evaluateSource("var __finalizationRegistryCleanupTarget1 = {};");
    evaluateSource("var __finalizationRegistryCleanupTarget2 = {};");
    registry.register(globalThis.__finalizationRegistryCleanupTarget1, "first");
    registry.register(globalThis.__finalizationRegistryCleanupTarget2, "second");
    markAsGarbage("__finalizationRegistryCleanupTarget1");
    markAsGarbage("__finalizationRegistryCleanupTarget2");
    gc();

    cleanupFinalizationRegistry(registry);

    expect(heldValues).toEqual(["first", "second"]);
});

test("unregister before and during cleanup of a large registry", () => {
    const heldValues = [];
    const tokens = Array.from({ length: 64 }, () => ({}));
    const registry = new FinalizationRegistry(held => {
        heldValues.push(held);
        if (held === 1) {
            expect(registry.unregister(tokens[1])).toBeFalse();
            expect(registry.unregister(tokens[2])).toBeTrue();
            throw new Error("stop cleanup");
        }
    });

    evaluateSource("var __largeRegistryTarget = {};");
    for (let i = 0; i < tokens.length; ++i) registry.register(globalThis.__largeRegistryTarget, i, tokens[i]);
    registry.register(globalThis.__largeRegistryTarget, "duplicate", tokens[2]);
    registry.register(globalThis.__largeRegistryTarget, "no token");
    markAsGarbage("__largeRegistryTarget");
    gc();

    expect(registry.unregister(tokens[0])).toBeTrue();
    expect(() => cleanupFinalizationRegistry(registry)).toThrowWithMessage(Error, "stop cleanup");
    expect(registry.unregister(tokens[3])).toBeTrue();
    cleanupFinalizationRegistry(registry);
    expect(heldValues).toEqual([1, ...Array.from({ length: 60 }, (_, i) => i + 4), "no token"]);
});

test("held values are kept alive until cleanup", () => {
    var heldValue;
    var registry = new FinalizationRegistry(value => {
        heldValue = value;
    });

    evaluateSource("var __finalizationRegistryHeldValueTarget = {};");
    evaluateSource("var __finalizationRegistryHeldValue = { marker: 1 };");
    registry.register(globalThis.__finalizationRegistryHeldValueTarget, globalThis.__finalizationRegistryHeldValue);
    markAsGarbage("__finalizationRegistryHeldValueTarget");
    markAsGarbage("__finalizationRegistryHeldValue");
    gc();

    cleanupFinalizationRegistry(registry);

    expect(heldValue.marker).toBe(1);
});

test("unregister tokens are held weakly", () => {
    var registry = new FinalizationRegistry(() => {});
    var target = {};
    evaluateSource("var __finalizationRegistryUnregisterToken = {};");
    var tokenRef = new WeakRef(globalThis.__finalizationRegistryUnregisterToken);

    registry.register(target, "held value", globalThis.__finalizationRegistryUnregisterToken);
    markAsGarbage("__finalizationRegistryUnregisterToken");
    clearKeptObjects();
    gc();

    expect(tokenRef.deref()).toBe(undefined);
});

test("a target that is its own unregister token can die", () => {
    var heldValues = [];
    var registry = new FinalizationRegistry(value => {
        heldValues.push(value);
    });

    evaluateSource("var __finalizationRegistryOwnToken = {};");
    registry.register(
        globalThis.__finalizationRegistryOwnToken,
        "held value",
        globalThis.__finalizationRegistryOwnToken
    );
    markAsGarbage("__finalizationRegistryOwnToken");
    clearKeptObjects();
    gc();

    cleanupFinalizationRegistry(registry);
    expect(heldValues).toEqual(["held value"]);
});

test("unregistering works after other tokens died", () => {
    var heldValues = [];
    var registry = new FinalizationRegistry(value => {
        heldValues.push(value);
    });

    // NB: So many records have the registry index them by their tokens.
    var tokens = [];
    var targets = [];
    (function () {
        for (var i = 0; i < 100; ++i) {
            var token = {};
            var target = {};
            targets.push(target);
            registry.register(target, i, token);
            if (i % 2 === 0) tokens.push(token);
        }
    })();
    expect(registry.unregister(tokens[0])).toBeTrue();
    clearKeptObjects();
    gc();

    expect(registry.unregister(tokens[0])).toBeFalse();
    for (var i = 1; i < 25; ++i) expect(registry.unregister(tokens[i])).toBeTrue();
    var lateToken = {};
    registry.register(targets[0], "late", lateToken);
    expect(registry.unregister(lateToken)).toBeTrue();
    for (var i = 25; i < 50; ++i) expect(registry.unregister(tokens[i])).toBeTrue();
    cleanupFinalizationRegistry(registry);
    expect(heldValues).toEqual([]);
});

test("automatic cleanup continues after a callback throws", () => {
    var heldValues = [];
    var registry = new FinalizationRegistry(value => {
        heldValues.push(value);
        if (value === "first") throw new Error("expected abrupt completion");
    });

    evaluateSource("var __finalizationRegistryCleanupAfterThrowTarget1 = {};");
    evaluateSource("var __finalizationRegistryCleanupAfterThrowTarget2 = {};");
    registry.register(globalThis.__finalizationRegistryCleanupAfterThrowTarget1, "first");
    registry.register(globalThis.__finalizationRegistryCleanupAfterThrowTarget2, "second");
    markAsGarbage("__finalizationRegistryCleanupAfterThrowTarget1");
    markAsGarbage("__finalizationRegistryCleanupAfterThrowTarget2");
    gc();

    runQueuedFinalizationRegistryCleanupJobs();

    expect(heldValues).toEqual(["first", "second"]);
});

test("cleanup helper errors", () => {
    var registry = new FinalizationRegistry(() => {});

    expect(() => {
        cleanupFinalizationRegistry(registry, 5);
    }).toThrowWithMessage(TypeError, "is not a function");

    expect(() => {
        cleanupFinalizationRegistry({});
    }).toThrowWithMessage(TypeError, "Not an object of type FinalizationRegistry");
});

test("collection during cleanup can clear an earlier target and a newly registered target", () => {
    const heldValues = [];
    const token = {};
    const registry = new FinalizationRegistry(held => {
        heldValues.push(held.name);
        if (held.name === "first") {
            registry.register(globalThis.__laterTarget, { name: "new" }, token);
            markAsGarbage("__laterTarget");
            gc();
        }
    });
    evaluateSource("var __laterTarget = {}, __firstTarget = {};");
    registry.register(globalThis.__laterTarget, { name: "earlier" }, token);
    registry.register(globalThis.__firstTarget, { name: "first" });
    registry.register(globalThis.__firstTarget, { name: "pending" });
    markAsGarbage("__firstTarget");
    gc();

    cleanupFinalizationRegistry(registry);
    expect(heldValues).toEqual(["first", "earlier", "pending", "new"]);
    expect(registry.unregister(token)).toBeFalse();
});

test("cleanup skips unregistered records and keeps live records with the same token", () => {
    const target = {};
    const token = {};
    const cancel = {};
    const heldValues = [];
    const registry = new FinalizationRegistry(value => {
        heldValues.push(value);
        if (value === 0) {
            expect(registry.unregister(cancel)).toBeTrue();
            registry.register(target, "added", cancel);
        }
        if (value === 2) {
            expect(registry.unregister(token)).toBeTrue();
            expect(registry.unregister(token)).toBeFalse();
            throw new Error("stop");
        }
    });
    evaluateSource("var __sharedCleanupTarget = {};");
    registry.register(target, "live", token);
    for (let i = 0; i < 100; ++i) {
        registry.register(globalThis.__sharedCleanupTarget, i, i % 2 ? cancel : token);
    }
    registry.register(globalThis.__sharedCleanupTarget, "last");
    markAsGarbage("__sharedCleanupTarget");
    gc();

    expect(() => cleanupFinalizationRegistry(registry)).toThrowWithMessage(Error, "stop");
    expect(heldValues).toEqual([0, 2]);
    expect(registry.unregister(cancel)).toBeTrue();
    cleanupFinalizationRegistry(registry);
    expect(heldValues).toEqual([0, 2, "last"]);
});

test("cleanup visits each dead record once after a live prefix", () => {
    const live = {};
    const count = 40000;
    let calls = 0;
    const registry = new FinalizationRegistry(value => {
        if (value !== calls++) throw new Error("unexpected held value");
    });
    evaluateSource("var __manyCleanupTarget = {};");
    for (let i = 0; i < count; ++i) registry.register(live, -1);
    for (let i = 0; i < count; ++i) registry.register(globalThis.__manyCleanupTarget, i);
    markAsGarbage("__manyCleanupTarget");
    gc();
    cleanupFinalizationRegistry(registry);
    expect(calls).toBe(count);
    expect(registry.unregister(live)).toBeFalse();
});

test("cleaning the last indexed record for a token skips cleared links", () => {
    const target = {};
    const token = {};
    const registry = new FinalizationRegistry(value => {
        if (value === 63) {
            expect(registry.unregister(token)).toBeTrue();
            expect(registry.unregister(token)).toBeFalse();
        }
    });
    registry.register(target, "live", token);
    evaluateSource("var __indexedCleanupTarget = {};");
    for (let i = 0; i < 64; ++i) registry.register(globalThis.__indexedCleanupTarget, i, token);
    expect(registry.unregister({})).toBeFalse();
    markAsGarbage("__indexedCleanupTarget");
    gc();
    cleanupFinalizationRegistry(registry);
    expect(registry.unregister(token)).toBeFalse();
    // Using the target here keeps it alive during the cleanup.
    expect(registry.unregister(target)).toBeFalse();
});
