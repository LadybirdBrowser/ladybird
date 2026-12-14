test("basic functionality", () => {
    expect(String.prototype.at).toHaveLength(1);

    const string = "abc";
    expect(string.at(0)).toBe("a");
    expect(string.at(1)).toBe("b");
    expect(string.at(2)).toBe("c");
    expect(string.at(3)).toBeUndefined();
    expect(string.at(Infinity)).toBeUndefined();
    expect(string.at(-1)).toBe("c");
    expect(string.at(-2)).toBe("b");
    expect(string.at(-3)).toBe("a");
    expect(string.at(-4)).toBeUndefined();
    expect(string.at(-Infinity)).toBeUndefined();
});

test("negative indices are truncated before counting from the end", () => {
    expect("abc".at(-0.9)).toBe("a");
    expect("abc".at(-1.9)).toBe("c");
    expect("abc".at(-(2 ** 32))).toBeUndefined();
});

test("UTF-16", () => {
    var s = "😀";
    expect(s).toHaveLength(2);
    expect(s.at(0)).toBe("\ud83d");
    expect(s.at(1)).toBe("\ude00");
    expect(s.at(2)).toBeUndefined();
});

test("out-of-range index is not converted to an integer type", () => {
    expect("abc".at(1e300)).toBeUndefined();
    expect("abc".at(-1e300)).toBeUndefined();
});
