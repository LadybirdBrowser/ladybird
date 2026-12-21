// Compiled code calls BigInt(value), BigInt.asIntN and BigInt.asUintN
// without a native frame for numbers and BigInts, with the same functions
// the builtins use, and calls the builtins for everything else.

function compiled(source, warmUp) {
    const f = new Function("bits", "value", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

test("compiled BigInt converts integral numbers and keeps BigInts", () => {
    const bigIntOf = compiled("return BigInt(value);", i => [0, i]);
    expect(bigIntOf(0, 5)).toBe(5n);
    expect(bigIntOf(0, -0)).toBe(0n);
    expect(bigIntOf(0, 2 ** 53)).toBe(9007199254740992n);
    expect(bigIntOf(0, 1e21)).toBe(1000000000000000000000n);
    expect(bigIntOf(0, -(2n ** 80n))).toBe(-(2n ** 80n));
    if (!jit.forcesExits) expect(jit.exitCount(bigIntOf)).toBe(0);
});

test("compiled BigInt throws and converts like the builtin", () => {
    const bigIntOf = compiled("return BigInt(value);", i => [0, i]);
    expect(() => bigIntOf(0, 1.5)).toThrow(RangeError);
    expect(() => bigIntOf(0, NaN)).toThrow(RangeError);
    expect(() => bigIntOf(0, Infinity)).toThrow(RangeError);
    expect(() => bigIntOf(0, undefined)).toThrow(TypeError);
    expect(() => bigIntOf(0, Symbol())).toThrow(TypeError);
    expect(() => bigIntOf(0, "1.5")).toThrow(SyntaxError);
    expect(bigIntOf(0, " 12 ")).toBe(12n);
    expect(bigIntOf(0, true)).toBe(1n);
    expect(bigIntOf(0, { valueOf: () => 3 })).toBe(3n);
    expect(() => new BigInt(1)).toThrow(TypeError);
    const construct = compiled("try { return new BigInt(value); } catch (error) { return error.message; }", () => [
        0,
        0n,
    ]);
    expect(construct(0, 1)).toBe("BigInt is not a constructor");
});

test("compiled asIntN and asUintN wrap BigInts", () => {
    const asIntN = compiled("return BigInt.asIntN(bits, value);", i => [64, BigInt(i)]);
    const asUintN = compiled("return BigInt.asUintN(bits, value);", i => [64, BigInt(i)]);
    const cases = [
        [64, 2n ** 63n],
        [64, -1n],
        [64, 2n ** 64n + 3n],
        [8, 255n],
        [8, -129n],
        [0, 5n],
        [1, 1n],
        [200, -(2n ** 150n)],
    ];
    for (const [bits, value] of cases) {
        expect(asIntN(bits, value)).toBe(BigInt.asIntN(bits, value));
        expect(asUintN(bits, value)).toBe(BigInt.asUintN(bits, value));
    }
    expect(asIntN(64, 2n ** 63n)).toBe(-(2n ** 63n));
    expect(asUintN(64, -1n)).toBe(2n ** 64n - 1n);
    expect(asUintN(100000, -1n)).toBe(2n ** 100000n - 1n);
    expect(asIntN(100000, -1n)).toBe(-1n);
    expect(asIntN(100000, 2n ** 99999n)).toBe(-(2n ** 99999n));
    expect(asUintN(100000, 2n ** 100000n + 5n)).toBe(5n);
    if (!jit.forcesExits) {
        expect(jit.exitCount(asIntN)).toBe(0);
        expect(jit.exitCount(asUintN)).toBe(0);
    }
});

test("compiled asIntN and asUintN convert and throw like the builtins", () => {
    const asIntN = compiled("return BigInt.asIntN(bits, value);", i => [64, BigInt(i)]);
    const asUintN = compiled("return BigInt.asUintN(bits, value);", i => [64, BigInt(i)]);
    expect(() => asIntN(-1, 1n)).toThrow(RangeError);
    expect(() => asUintN(-1, 1n)).toThrow(RangeError);
    expect(() => asUintN(2 ** 31, -1n)).toThrowWithMessage(RangeError, "Maximum BigInt size exceeded");
    expect(() => asIntN(8, 1)).toThrow(TypeError);
    expect(() => asUintN(8, 1)).toThrow(TypeError);
    expect(asIntN(8, "255")).toBe(-1n);
    expect(asUintN(8, true)).toBe(1n);
    expect(asIntN(8.9, 255n)).toBe(-1n);
    const order = [];
    const bits = {
        valueOf() {
            order.push("bits");
            return 8;
        },
    };
    const value = {
        valueOf() {
            order.push("value");
            return 256n;
        },
    };
    expect(asUintN(bits, value)).toBe(0n);
    expect(order).toEqual(["bits", "value"]);
    expect(() => asIntN(-1, { valueOf: () => expect.fail("converted") })).toThrow(RangeError);
});

test("compiled BigInt calls replaced builtins", () => {
    const asIntN = compiled("return BigInt.asIntN(bits, value);", i => [64, BigInt(i)]);
    const original = BigInt.asIntN;
    BigInt.asIntN = bits => "replaced " + bits;
    try {
        expect(asIntN(8, 1n)).toBe("replaced 8");
    } finally {
        BigInt.asIntN = original;
    }
    expect(asIntN(8, 255n)).toBe(-1n);
});
