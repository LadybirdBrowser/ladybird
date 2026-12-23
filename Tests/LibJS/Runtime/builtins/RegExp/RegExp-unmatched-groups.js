test("groups that are repeated zero times do not match", () => {
    for (const regex of [/(a){0}b/, /(a){0}[ab]/, /(a){0}\w/, /(a){0}b+/, /(a){0}bc/]) {
        const match = regex.exec("-bc");
        expect(match.index).toBe(1);
        expect(match).toHaveLength(2);
        expect(match[1]).toBeUndefined();
    }
    const match = /(a){0}b/.exec("ab");
    expect(match.index).toBe(1);
    expect(match[0]).toBe("b");
    expect(match[1]).toBeUndefined();
    expect("b".replace(/(a){0}b/, (match, group) => typeof group)).toBe("undefined");
});
