test("basic functionality", () => {
    expect(String.prototype.charAt).toHaveLength(1);

    var s = "Foobar";
    expect(typeof s).toBe("string");
    expect(s).toHaveLength(6);

    expect(s.codePointAt(0)).toBe(70);
    expect(s.codePointAt(1)).toBe(111);
    expect(s.codePointAt(2)).toBe(111);
    expect(s.codePointAt(3)).toBe(98);
    expect(s.codePointAt(4)).toBe(97);
    expect(s.codePointAt(5)).toBe(114);
    expect(s.codePointAt(6)).toBe(undefined);
    expect(s.codePointAt(-1)).toBe(undefined);

    expect(s.codePointAt()).toBe(70);
    expect(s.codePointAt(NaN)).toBe(70);
    expect(s.codePointAt("foo")).toBe(70);
    expect(s.codePointAt(undefined)).toBe(70);
});

test("UTF-16", () => {
    var s = "😀";
    expect(s).toHaveLength(2);
    expect(s.codePointAt(0)).toBe(0x1f600);
    expect(s.codePointAt(1)).toBe(0xde00);
    expect(s.codePointAt(2)).toBe(undefined);
});

test("read code points from ropes and repetitions", () => {
    const repeated = "a雪".repeat(4096);
    expect(repeated.codePointAt(8171)).toBe(0x96ea);
    expect(getStringExternalMemorySize(repeated)).toBe(0);
    const prefix = "A".repeat(2048) + "\ud83d";
    const suffix = "\ude00" + "B".repeat(2048);
    const rope = prefix + suffix;
    expect(rope.codePointAt(2048)).toBe(0x1f600);
    expect(getStringExternalMemorySize(rope)).toBe(0);

    let nested = prefix + suffix;
    for (let i = 0; i < 128; ++i) nested = "x" + nested + "y";
    const middle = nested.slice(128, -128);
    expect(middle.codePointAt(2048)).toBe(0x1f600);
    expect(getStringExternalMemorySize(nested)).toBe(0);
    expect(middle.slice(2047, 2051)).toBe("A😀B");

    const pairs = "\udc00\ud800".repeat(1024);
    expect(pairs.codePointAt(1)).toBe(0x10000);
    expect(getStringExternalMemorySize(pairs)).toBe(0);
    expect("\udc00\ud800".repeat(1024).codePointAt(2047)).toBe(0xd800);
});
