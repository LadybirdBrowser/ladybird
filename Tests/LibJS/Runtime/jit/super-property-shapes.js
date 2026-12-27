// Compiled code that exits because the object `super` looks properties up in has a new shape speculates again once the
// interpreter has cached that shape, like it does for other property gets.

test("super properties are speculated on again after a new shape", () => {
    // NB: A new function each time, since a function remembers the shapes it saw when the test runs again.
    const home = new Function("return { get() { return super.value; } };")();
    const { get } = home;
    const objects = [{ value: 1 }, { a: 1, value: 2 }, { a: 1, b: 1, value: 3 }];
    function getFrom(index) {
        Object.setPrototypeOf(home, objects[index]);
        expect(get()).toBe(index + 1);
    }
    // NB: Compiled code of this would inline the getter, and count its exits as its own.
    jit.neverCompile(getFrom);
    jit.prepare(get);
    for (let i = 0; i < 20; ++i) getFrom(0);
    expect(jit.compile(get)).toBe(jit.enabled);
    for (let i = 0; i < 40; ++i) getFrom(1);
    // NB: The loop may have run in compiled code that inlined the getter, which leaves the getter its old code.
    jit.discard(get);
    expect(jit.compile(get)).toBe(jit.enabled);
    if (!jit.enabled || jit.forcesExits || jit.forcesDiscards) return;
    getFrom(0);
    getFrom(1);
    expect(jit.exitCount(get)).toBe(0);
    // NB: Only code that speculates on the shapes it knows exits for another one.
    getFrom(2);
    expect(jit.exitCount(get)).toBe(1);
});
