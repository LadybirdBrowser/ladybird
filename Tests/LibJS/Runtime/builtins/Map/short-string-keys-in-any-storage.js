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

test("Latin-1 and UTF-16 keys keep their identity across width and length boundaries", () => {
    for (const key of ["é\0øÿÜÀß", "é\0øÿÜÀßÿ", "中b", "😃a", "\ud83d", "\ude03", "\u0100\0", "\0\u0100"]) {
        const source = "large string with a wide character 😀" + key + "!";
        const slice = source.slice(-key.length - 1, -1);
        const rebuilt = String.fromCharCode(...key.split("").map(c => c.charCodeAt(0)));

        // The ninth insertion builds the hash index. Exercise both lookup paths.
        for (const initialSize of [0, 8]) {
            const map = new Map();
            for (let i = 0; i < initialSize; ++i) map.set(i, i);
            map.set(key, 1);
            expect(map.get(slice)).toBe(1);
            map.set(slice, 2);
            expect(map.size).toBe(initialSize + 1);
            expect(map.get(rebuilt)).toBe(2);
        }
        expect({ [key]: 3 }[slice]).toBe(3);
    }
});
