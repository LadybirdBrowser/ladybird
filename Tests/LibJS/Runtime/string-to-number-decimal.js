// The strings go through an array, so that no conversion is folded at compile time.
test("decimal strings convert to the nearest number", () => {
    for (const [string, expected] of [
        ["0", 0],
        ["7", 7],
        ["00012", 12],
        ["+12.5", 12.5],
        ["-12.5", -12.5],
        ["5.", 5],
        [".5", 0.5],
        ["-.25", -0.25],
        ["0.1", 0.1],
        ["0.3", 0.3],
        ["1.005", 1.005],
        ["0.000001", 0.000001],
        ["123456.789012345", 123456.789012345],
        ["999999999999999", 999999999999999],
        ["9007199254740993", 9007199254740992],
        ["0.1234567890123456789", 0.12345678901234568],
        ["1e3", 1000],
        ["1.5e-7", 1.5e-7],
        [" 1.5\n", 1.5],
    ]) {
        expect(Number(string)).toBe(expected);
        expect(string - 0).toBe(expected);
    }
});

test("negative zero keeps its sign", () => {
    for (const string of ["-0", "-0.0", "-.0", "-0.000"]) expect(Object.is(Number(string), -0)).toBeTrue();
    for (const string of ["0", "+0.0", ".0", ""]) expect(Object.is(Number(string), 0)).toBeTrue();
});

test("strings that are no decimal number are NaN", () => {
    for (const string of [".", "-", "+", "-.", "+-1", "1.2.3", "1..2", "1,5", "1_000", "5px", "1 2", "--1"])
        expect(Number(string)).toBeNaN();
});
