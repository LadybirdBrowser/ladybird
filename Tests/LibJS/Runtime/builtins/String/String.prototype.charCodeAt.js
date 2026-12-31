test("basic functionality", () => {
    expect(String.prototype.charAt).toHaveLength(1);

    var s = "Foobar";
    expect(typeof s).toBe("string");
    expect(s).toHaveLength(6);

    expect(s.charCodeAt(0)).toBe(70);
    expect(s.charCodeAt(1)).toBe(111);
    expect(s.charCodeAt(2)).toBe(111);
    expect(s.charCodeAt(3)).toBe(98);
    expect(s.charCodeAt(4)).toBe(97);
    expect(s.charCodeAt(5)).toBe(114);
    expect(s.charCodeAt(6)).toBe(NaN);
    expect(s.charCodeAt(-1)).toBe(NaN);

    expect(s.charCodeAt()).toBe(70);
    expect(s.charCodeAt(NaN)).toBe(70);
    expect(s.charCodeAt("foo")).toBe(70);
    expect(s.charCodeAt(undefined)).toBe(70);
});

test("UTF-16", () => {
    var s = "😀";
    expect(s).toHaveLength(2);
    expect(s.charCodeAt(0)).toBe(0xd83d);
    expect(s.charCodeAt(1)).toBe(0xde00);
    expect(s.charCodeAt(2)).toBe(NaN);
});

test("accessing individual code units of concatenated strings", () => {
    const left = "äß".repeat(64) + "\ud83d";
    const right = "\ude00" + "あ".repeat(64);
    for (const [index, unit] of [
        [0, 0xe4],
        [127, 0xdf],
        [128, 0xd83d],
        [129, 0xde00],
        [130, 0x3042],
    ]) {
        const string = left.concat(right, "!", left);
        expect(string.charCodeAt(index)).toBe(unit);
        expect(string.charCodeAt(index)).toBe(unit);
        expect(string.at(-1)).toBe("\ud83d");
        expect(string.codePointAt(128)).toBe(0x1f600);
    }

    let string = "a".repeat(64);
    for (let i = 0; i < 8192; ++i) string += "b";
    expect(string.charCodeAt(0)).toBe(97);
    expect(string.charCodeAt(string.length - 1)).toBe(98);
});

test("read both widths of inline JSON strings", () => {
    for (const expected of ["Alice", "André", "Ë".repeat(12), "星é", "ää\u0000😀", "😀a\ud800b"]) {
        const string = JSON.parse(JSON.stringify(expected));
        for (let i = 0; i < expected.length; ++i) {
            expect(string.charCodeAt(i)).toBe(expected.charCodeAt(i));
            expect(string.codePointAt(i)).toBe(expected.codePointAt(i));
            expect(string[i]).toBe(expected[i]);
        }
        expect(string[expected.length]).toBeUndefined();
    }
});
