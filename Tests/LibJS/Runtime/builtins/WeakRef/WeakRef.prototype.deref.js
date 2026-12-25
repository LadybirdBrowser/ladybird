test("length is 0", () => {
    expect(WeakRef.prototype.deref).toHaveLength(0);
});

test("basic functionality", () => {
    var originalObject = { a: 1 };
    var objectWeakRef = new WeakRef(originalObject);

    expect(objectWeakRef.deref()).toBe(originalObject);

    var originalSymbol = { a: 1 };
    var symbolWeakRef = new WeakRef(originalSymbol);

    expect(symbolWeakRef.deref()).toBe(originalSymbol);
});

test("object kept alive for current synchronous execution sequence", () => {
    var weakRef;
    {
        weakRef = new WeakRef({ a: 1 });
    }
    weakRef.deref();
    gc();
    // This is fine 🔥
    expect(weakRef.deref()).not.toBe(undefined);
});

test("symbol kept alive for current synchronous execution sequence", () => {
    var weakRef;
    {
        weakRef = new WeakRef(Symbol("foo"));
    }
    weakRef.deref();
    gc();
    // This is fine 🔥
    expect(weakRef.deref()).not.toBe(undefined);
});

describe("targets stay alive until the end of the job", () => {
    const COUNT = 50;

    function makeRefs() {
        const refs = [];
        for (let i = 0; i < COUNT; ++i) refs.push(new WeakRef({ i }));
        return refs;
    }

    function countLiveTargets(refs) {
        let count = 0;
        for (const ref of refs) if (ref.deref() !== undefined) ++count;
        return count;
    }

    test("after functions returned", () => {
        const refs = makeRefs();
        expect(countLiveTargets(refs)).toBe(COUNT);
        gc();
        expect(countLiveTargets(refs)).toBe(COUNT);
    });

    test("after a WeakRef that was dereferenced died", () => {
        const refs = makeRefs();
        const otherRefs = [];
        (function () {
            for (const ref of refs) otherRefs.push(new WeakRef(ref.deref()));
        })();
        clearKeptObjects();
        expect(countLiveTargets(otherRefs)).toBe(COUNT);
        otherRefs.length = 0;
        gc();
        gc();
        expect(countLiveTargets(refs)).toBe(COUNT);
    });

    test("and can die after it", () => {
        const refs = makeRefs();
        expect(countLiveTargets(refs)).toBe(COUNT);
        clearKeptObjects();
        gc();
        // NB: A stale value on the stack can keep some of them alive.
        expect(countLiveTargets(refs)).toBeLessThan(COUNT / 2);
    });
});
