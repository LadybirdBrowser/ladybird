test("a Unicode search starting inside a surrogate pair matches the whole pair", () => {
    for (const matcher of [/😀/gu, /\u{1F600}/gu, /(?:😀)/gu, /😀/gv, /\u{1F600}/gv, /(?:😀)/gv]) {
        matcher.lastIndex = 1;
        const match = matcher.exec("😀");
        expect(match).not.toBeNull();
        expect(match[0]).toBe("😀");
        expect(match.index).toBe(0);
        expect(matcher.lastIndex).toBe(2);
    }
});

test("match indices start at the leading surrogate even when a later match exists", () => {
    for (const matcher of [/😀/dgu, /😀/dgv]) {
        matcher.lastIndex = 2;
        const match = matcher.exec("a😀😀");
        expect(match.index).toBe(1);
        expect(match.indices[0]).toEqual([1, 3]);
        expect(matcher.lastIndex).toBe(3);
    }
});
