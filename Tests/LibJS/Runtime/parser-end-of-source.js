test("scans at the end of Latin-1 and UTF-16 sources", () => {
    for (const prefix of ["", "/*λ*/"]) {
        for (let length = 0; length <= 64; ++length) {
            const suffix = "x".repeat(length);
            const name = "variable" + suffix;
            expect(eval(prefix + "var " + name + " = 23; " + name)).toBe(23);
            expect(eval(prefix + "42 //" + suffix)).toBe(42);
            expect(eval(prefix + "'text" + suffix + "'")).toBe("text" + suffix);
            expect(eval(prefix + "x => x + '" + suffix + "'")("a")).toBe("a" + suffix);
            expect(() => eval(prefix + "/*" + suffix)).toThrow(SyntaxError);
            expect(() => eval(prefix + "'text" + suffix)).toThrow(SyntaxError);
        }
    }
});
