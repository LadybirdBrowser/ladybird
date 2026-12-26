// The helpers of Object.assign, Object.getOwnPropertyDescriptor and ArraySpeciesCreate decline for whole kinds of
// arguments. A declined call exits the compiled code, and code compiled after that calls the builtin natively.
// ArraySpeciesCreate runs inside Array.prototype.map and filter, which compiled code inlines: its exits count for the
// function they were inlined into, but are not among its exit sites.

function compiled(parameters, source, warmUp) {
    const f = new Function(...parameters, source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

function expectDeclineExited(f) {
    if (jit.forcesDiscards) return;
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (jit.enabled && !jit.forcesExits) expect(jit.exitCount(f)).toBe(1);
}

// Code compiled after the exit calls the builtin natively, so declining arguments no longer exit.
function expectNoExitOnceRecompiled(f, ...declining) {
    jit.discard(f);
    expect(jit.compile(f)).toBe(jit.enabled);
    f(...declining);
    if (!jit.forcesExits) expect(jit.exitCount(f)).toBe(0);
}

test("Object.assign", () => {
    const copy = compiled(["a"], "return Object.assign({}, a);", i => [{ x: i }]);
    expect(
        copy({
            get x() {
                return 1;
            },
        })
    ).toEqual({ x: 1 });
    expectDeclineExited(copy);
    expectNoExitOnceRecompiled(copy, [5]);
});

test("Object.getOwnPropertyDescriptor", () => {
    const describe = compiled(["o"], "return Object.getOwnPropertyDescriptor(o, 'x');", i => [{ x: i }]);
    expect(describe(new Proxy({ x: 2 }, {})).value).toBe(2);
    expectDeclineExited(describe);
    expectNoExitOnceRecompiled(describe, new Proxy({ x: 3 }, {}));
});

test("Object.getOwnPropertyDescriptor of a native accessor whose functions were not made yet", () => {
    // NB: The getter and setter of RegExp.input are made the first time something asks for them, which the helper
    //     leaves to the builtin. A repeat of this file in the same realm finds them made, and the helper takes them.
    const notMadeYet = !globalThis.regExpInputWasDescribed;
    globalThis.regExpInputWasDescribed = true;
    // NB: The warm-up describes an accessor, so that the realm has made the shape of accessor descriptors.
    const describe = compiled(["o", "k"], "return Object.getOwnPropertyDescriptor(o, k);", i => [
        {
            get x() {
                return i;
            },
        },
        "x",
    ]);
    const descriptor = describe(RegExp, "input");
    const later = Object.getOwnPropertyDescriptor(RegExp, "input");
    expect(descriptor.get).toBe(later.get);
    expect(descriptor.set).toBe(later.set);
    if (notMadeYet) {
        expectDeclineExited(describe);
        expectNoExitOnceRecompiled(describe, RegExp, "input");
    } else if (!jit.forcesExits) {
        expect(jit.exitCount(describe)).toBe(0);
    }
});

class SubclassArray extends Array {}

test("ArraySpeciesCreate", () => {
    const subclassArray = SubclassArray.from([1, 2]);
    // NB: The warm-up sees arrays of the subclass too, so that the code looks map up on them.
    const map = compiled(["a"], "return a.map(x => x + 1);", i => [i === 0 ? subclassArray : [1, 2, i]]);
    const mapped = map(subclassArray);
    expect(mapped instanceof SubclassArray).toBeTrue();
    expect([...mapped]).toEqual([2, 3]);
    // NB: Only a map that is inlined calls the helper.
    if (jit.inlines) expectDeclineExited(map);
    expectNoExitOnceRecompiled(map, SubclassArray.from([3]));
    expect(map([1, 2])).toEqual([2, 3]);
});

// A site that sees both plain arrays and arrays of a subclass exits for each of the latter only until the compiled
// code is discarded, after EXIT_COUNT_BEFORE_DISCARD exits. The discard records the sites that exited, and the code
// compiled after that calls the builtin there, so every recompilation leaves fewer sites that can exit.
test("ArraySpeciesCreate at a site that sees arrays of a subclass too", () => {
    const subclassArray = SubclassArray.from([1, 2]);
    for (const source of ["return a.map(x => x + 1);", "return a.filter(x => x > 1);"]) {
        const f = compiled(["a"], source, i => [i & 1 ? subclassArray : [1, 2, i]]);
        let compilations = 1;
        for (;;) {
            for (let i = 0; i < 24; ++i) {
                const result = f(i & 1 ? subclassArray : [1, 2, 3]);
                expect(result instanceof SubclassArray).toBe((i & 1) === 1);
            }
            if (!jit.enabled || jit.forcesExits || jit.forcesDiscards) break;
            // NB: The exit count of discarded code is 0 too.
            if (jit.isCompiled(f) && jit.exitCount(f) === 0) break;
            expect(compilations).toBeLessThan(4);
            expect(jit.compile(f)).toBeTrue();
            ++compilations;
        }
    }
});
