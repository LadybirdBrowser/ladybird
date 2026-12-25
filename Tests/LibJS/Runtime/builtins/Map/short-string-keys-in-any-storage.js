test("finds short string keys however they are stored", () => {
    const map = new Map();
    for (let i = 0; i < 32; ++i) map.set("key" + i, i);
    map.set("length", "static");
    map.set("abc\u00e9", "latin1");
    map.set("", "empty");

    const wide = "\u{1f600}key7length";
    expect(map.get(wide.slice(2, 6))).toBe(7);
    expect(map.get(wide.slice(6))).toBe("static");
    expect(map.get("a long prefix of key12".slice(-5))).toBe(12);
    expect(map.get(["key", "31"].join(""))).toBe(31);
    expect(map.get("len".concat("gth"))).toBe("static");
    expect(map.get("\u{1f600}abc\u00e9".slice(2))).toBe("latin1");
    expect(map.get(wide.slice(2, 2))).toBe("empty");
    expect(map.has("key32")).toBeFalse();
});
