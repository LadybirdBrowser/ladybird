test("basic functionality", () => {
    expect(String.prototype.toUpperCase).toHaveLength(0);

    expect("ω".toUpperCase()).toBe("Ω");
    expect("Ω".toUpperCase()).toBe("Ω");
    expect("😀".toUpperCase()).toBe("😀");

    expect("foo".toUpperCase()).toBe("FOO");
    expect("Foo".toUpperCase()).toBe("FOO");
    expect("FOO".toUpperCase()).toBe("FOO");

    expect(("b" + "a" + +"n" + "a").toUpperCase()).toBe("BANANA");
});

test("special case folding", () => {
    expect("\u00DF".toUpperCase()).toBe("\u0053\u0053");
    expect("\u0130".toUpperCase()).toBe("\u0130");
    expect("\uFB00".toUpperCase()).toBe("\u0046\u0046");
    expect("\uFB01".toUpperCase()).toBe("\u0046\u0049");
    expect("\uFB02".toUpperCase()).toBe("\u0046\u004C");
    expect("\uFB03".toUpperCase()).toBe("\u0046\u0046\u0049");
    expect("\uFB04".toUpperCase()).toBe("\u0046\u0046\u004C");
    expect("\uFB05".toUpperCase()).toBe("\u0053\u0054");
    expect("\uFB06".toUpperCase()).toBe("\u0053\u0054");
    expect("\u0390".toUpperCase()).toBe("\u0399\u0308\u0301");
    expect("\u03B0".toUpperCase()).toBe("\u03A5\u0308\u0301");
    expect("\u1FB7".toUpperCase()).toBe("\u0391\u0342\u0399");
    expect("\u1FC7".toUpperCase()).toBe("\u0397\u0342\u0399");
    expect("\u1FF7".toUpperCase()).toBe("\u03A9\u0342\u0399");
});

test("expansions mixed with supplementary letters and unpaired surrogates", () => {
    const prefix = "A".repeat(63);
    expect((prefix + "𐐨ﬃßΐ").toUpperCase()).toBe(prefix + "𐐀FFISSΙ\u0308\u0301");
    expect("\uD801ß\uDC00ıſ".toUpperCase()).toBe("\uD801SS\uDC00IS");
});

test("uppercase ASCII across inline storage boundaries", () => {
    for (const length of [7, 8, 15, 16, 17, 31, 32, 33]) {
        const input = "az\0{".repeat(9).slice(0, length);
        const expected = "AZ\0{".repeat(9).slice(0, length);
        const result = input.toUpperCase();
        expect(result).toBe(expected);
        expect(result.toUpperCase()).toBe(expected);
        expect({ [result]: length }[expected]).toBe(length);
    }
});

test("case mapping repeated strings", () => {
    expect("ßÿe".repeat(1024).toUpperCase()).toBe("SSŸE".repeat(1024));
    expect("ÉCOLE".repeat(1024).toLowerCase()).toBe("école".repeat(1024));
    expect("AΣ".repeat(1024).toLowerCase()).toBe("aσ".repeat(1023) + "aς");
    expect(() => "ß".repeat(2 ** 29).toUpperCase()).toThrow(RangeError);
});

test("repeated wide text preserves case mapping context across copies", () => {
    const source = "雪abcﬀ".repeat(512);
    const result = source.toUpperCase();
    expect(getStringExternalMemorySize(source)).toBe(0);
    expect(getStringExternalMemorySize(result)).toBe(0);
    expect(result).toBe("雪ABCFF".repeat(512));
    expect("İ雪A".repeat(512).toLowerCase()).toBe("i\u0307雪a".repeat(512));
    expect("ΣA".repeat(512).toLowerCase()).toBe("σa".repeat(512));

    // U+10428 DESERET SMALL LETTER LONG I crosses the boundary between two copies.
    const splitPair = "\udc28\ud801".repeat(512);
    expect(splitPair.toUpperCase()).toBe("\udc28" + "\u{10400}".repeat(511) + "\ud801");
});
