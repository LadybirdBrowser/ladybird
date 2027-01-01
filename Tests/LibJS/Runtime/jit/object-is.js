test("Object.is compares numbers in either representation and preserves signed zero", () => {
    function same(x, y) {
        return Object.is(x, y);
    }
    function branch(x, y) {
        return Object.is(x, y) ? 1 : 0;
    }

    // Crossing into the int32 range from a double can leave an integral double.
    let below = -2147483649;
    let above = 2147483648;
    const bits = new BigUint64Array([0x7ff0000000000001n, 0xffffffffffffffffn]);
    const values = [
        ++below,
        -2147483648,
        --above,
        2147483647,
        -0,
        0,
        0.125,
        Infinity,
        -Infinity,
        NaN,
        ...new Float64Array(bits.buffer),
        null,
        false,
        Symbol(),
        1n,
        "0",
        "short",
        ["sho", "rt"].join(""),
        "shorT",
        "🐞",
        "\ud83d" + "\udc1e",
        "abc".repeat(12),
        "abcabc".repeat(6),
    ];
    for (const f of [same, branch]) {
        jit.prepare(f);
        for (let i = 0; i < 10; ++i) f(i, i);
        expect(jit.compile(f)).toBe(jit.enabled);
        for (const x of values) {
            for (const y of values) {
                const expected = x === y ? x !== 0 || 1 / x === 1 / y : x !== x && y !== y;
                expect(f(x, y)).toBe(f === same ? expected : +expected);
            }
        }
    }
});
