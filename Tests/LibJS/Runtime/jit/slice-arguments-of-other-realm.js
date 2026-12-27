// `slice.call(arguments)` with the `slice` of another realm creates an array of that realm, also in compiled code.

test("Array.prototype.slice of another realm", () => {
    const other = createRealm();
    const { slice } = other.Array.prototype;
    // NB: This makes `slice.call` the one of this realm, which compiled code knows.
    Object.setPrototypeOf(slice, Function.prototype);
    for (const source of ["return slice.call(arguments);", "return slice.call(arguments, 1);"]) {
        const f = new Function("slice", `return function () { ${source} };`)(slice);
        jit.prepare(f);
        for (let i = 0; i < 20; ++i) expect(f(1, 2)).toBeInstanceOf(other.Array);
        expect(jit.compile(f)).toBe(jit.enabled);
        for (let i = 0; i < 5; ++i) expect(f(1, 2)).toBeInstanceOf(other.Array);
    }
});
