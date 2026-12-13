// A builtin called through an interpreted helper has to run its own loop, even
// when a direct call elsewhere could inline it with one specific callback.
test("array methods called through an interpreted helper", () => {
    function apply(method, array, callback, thisArg) {
        return method.call(array, callback, thisArg);
    }
    if (jit.enabled) jit.neverCompile(apply);

    const items = Array.from({ length: 64 }, (_, i) => i);
    const inc = value => value + 1;
    for (let i = 0; i < 500; ++i) {
        const result = apply(Array.prototype.map, items, inc);
        expect(result[63]).toBe(64);
    }

    const receiver = { offset: 10 };
    const seen = [];
    const result = apply(
        Array.prototype.map,
        [1, 2, 3],
        function (value, index, array) {
            seen.push(index);
            if (index === 0) {
                delete array[1];
                array.push(4);
            }
            return value + this.offset;
        },
        receiver
    );
    expect(seen).toEqual([0, 2]);
    expect(result.length).toBe(3);
    expect(result[0]).toBe(11);
    expect(1 in result).toBeFalse();
    expect(result[2]).toBe(13);

    const thrown = {};
    let caught;
    try {
        apply(Array.prototype.map, items, () => {
            throw thrown;
        });
    } catch (error) {
        caught = error;
    }
    expect(caught).toBe(thrown);
    expect(apply(Array.prototype.map, [1], inc)).toEqual([2]);
});

test("a short-circuiting builtin can start visiting later elements", () => {
    function check(array) {
        return array.every(value => value > 0);
    }
    if (jit.enabled) jit.neverCompile(check);

    const items = [0, 1, 2];
    for (let i = 0; i < 500; ++i) expect(check(items)).toBeFalse();
    items[0] = 1;
    expect(check(items)).toBeTrue();
    items[2] = 0;
    expect(check(items)).toBeFalse();
});
