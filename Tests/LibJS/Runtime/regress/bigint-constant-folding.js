describe("BigInt constant folding", () => {
    test("BigInt equality and ordering compare all digits", () => {
        expect(0x10000000000000000n === 18446744073709551616n).toBeTrue();
        expect(18446744073709551616n !== 18446744073709551617n).toBeTrue();
        expect(0x10000000000000000n == 18446744073709551616n).toBeTrue();
        expect(18446744073709551616n != 18446744073709551617n).toBeTrue();
        expect(18446744073709551616n < 18446744073709551617n).toBeTrue();
        expect(18446744073709551617n > 18446744073709551616n).toBeTrue();
        expect(0x10000000000000000n <= 18446744073709551616n).toBeTrue();
        expect(0x10000000000000000n >= 18446744073709551616n).toBeTrue();
    });

    test("division and remainder with negative operands", () => {
        expect((0n - 7n) / 3n).toBe(-2n);
        expect((0n - 7n) % 3n).toBe(-1n);
        expect(7n / (0n - 3n)).toBe(-2n);
        expect(7n % (0n - 3n)).toBe(1n);
    });

    test("powers and shifts on either side of the folding limits", () => {
        expect(2n ** 1000n).toBe(1n << 1000n);
        expect(2n ** 1001n).toBe(1n << 1001n);
        expect(1n << 512n).toBe(2n ** 512n);
        expect(1n << 513n).toBe(2n ** 513n);
        expect(1n >> (0n - 512n)).toBe(2n ** 512n);
        expect(1n >> (0n - 513n)).toBe(2n ** 513n);
    });

    test("operations that throw are left for evaluation", () => {
        expect(() => 1n / 0n).toThrow(RangeError);
        expect(() => 1n % 0n).toThrow(RangeError);
        expect(() => 2n ** (0n - 1n)).toThrow(RangeError);
        expect(() => 1n >>> 0n).toThrow(TypeError);
    });

    test("conversion to string is decimal", () => {
        expect(0x10n + "").toBe("16");
        expect(0x1_0n + "").toBe("16");
    });

    test("comparison with Number at the signed 64-bit boundary", () => {
        expect(9223372036854775808n == 9223372036854775808).toBeTrue();
        expect(9223372036854775807n < 9223372036854775808).toBeTrue();
        expect(18446744073709551616n == 18446744073709551616).toBeTrue();
    });
});
