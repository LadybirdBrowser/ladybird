test("a hoisted function's destination cannot be patched in the body", () => {
    function run(object) {
        // The object literal ends at the same byte offset in the body as NewFunction in the prologue.
        var first, second;
        function nested() {
            return nested;
        }
        object.first = first;
        second = {};
        return second;
    }

    expect(run({})).toEqual({});
});
