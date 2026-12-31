test("basic functionality", () => {
    expect(String.prototype.padStart).toHaveLength(1);

    var s = "foo";
    expect(s.padStart(-1)).toBe("foo");
    expect(s.padStart(0)).toBe("foo");
    expect(s.padStart(3)).toBe("foo");
    expect(s.padStart(5)).toBe("  foo");
    expect(s.padStart(10)).toBe("       foo");
    expect(s.padStart("5")).toBe("  foo");
    expect(s.padStart([[["5"]]])).toBe("  foo");
    expect(s.padStart(2, "+")).toBe("foo");
    expect(s.padStart(5, "+")).toBe("++foo");
    expect(s.padStart(5, 1)).toBe("11foo");
    expect(s.padStart(10, null)).toBe("nullnulfoo");
    expect(s.padStart(10, "bar")).toBe("barbarbfoo");
    expect(s.padStart(10, "123456789")).toBe("1234567foo");
});

test("UTF-16", () => {
    var s = "😀";
    expect(s).toHaveLength(2);
    expect(s.padStart(-1)).toBe("😀");
    expect(s.padStart(0)).toBe("😀");
    expect(s.padStart(1)).toBe("😀");
    expect(s.padStart(2)).toBe("😀");
    expect(s.padStart(3)).toBe(" 😀");
    expect(s.padStart(10)).toBe("        😀");

    expect(s.padStart(2, "😀")).toBe("😀");
    expect(s.padStart(3, "😀")).toBe("\ud83d😀");
    expect(s.padStart(4, "😀")).toBe("😀😀");
    expect(s.padStart(5, "😀")).toBe("😀\ud83d😀");
});

test("result longer than the maximum string length", () => {
    expect(() => {
        "a".padStart(2 ** 32);
    }).toThrowWithMessage(RangeError, "string size must not overflow");
    expect(() => {
        "a".padStart(2 ** 53 - 1, "xyz");
    }).toThrowWithMessage(RangeError, "string size must not overflow");
    expect("a".padStart(2 ** 53 - 1, "")).toBe("a");
});

test("truncated filler can change storage width or split a surrogate pair", () => {
    const input = ("x" + "é".repeat(34)).slice(1);
    expect(input.padStart(35, "é雪")).toBe("é" + input);
    expect(input.padEnd(35, "😀")).toBe(input + "\ud83d");
    expect("雪".padStart(6, "éx")).toBe("éxéxé雪");
    expect("雪".padEnd(6, "éx")).toBe("雪éxéxé");
});

test("convert the filler before checking the size of the padded string", () => {
    const huge = Number.MAX_SAFE_INTEGER;
    expect("x".padStart(huge, "")).toBe("x");
    expect(() => "x".padEnd(huge, Symbol())).toThrow(TypeError);
    expect(() => "x".padEnd(huge, " ")).toThrow(RangeError);
});
