test("basic functionality", () => {
    expect(String.prototype.repeat).toHaveLength(1);

    expect("foo".repeat(0)).toBe("");
    expect("".repeat(Number.MAX_VALUE)).toBe("");
    expect("foo".repeat(1)).toBe("foo");
    expect("foo".repeat(2)).toBe("foofoo");
    expect("foo".repeat(3)).toBe("foofoofoo");
    expect("foo".repeat(3.1)).toBe("foofoofoo");
    expect("foo".repeat(3.5)).toBe("foofoofoo");
    expect("foo".repeat(3.9)).toBe("foofoofoo");
    expect("foo".repeat(null)).toBe("");
    expect("foo".repeat(undefined)).toBe("");
    expect("foo".repeat([])).toBe("");
    expect("foo".repeat("")).toBe("");
});

test("throws correct range errors", () => {
    expect(() => {
        "foo".repeat(-1);
    }).toThrowWithMessage(RangeError, "repeat count must be a positive number");

    expect(() => {
        "foo".repeat(Infinity);
    }).toThrowWithMessage(RangeError, "repeat count must be a finite number");

    expect(() => {
        "foo".repeat(0xffffffffff);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");

    expect(() => {
        "aa".repeat(0x80000000);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");

    expect(() => {
        "a".repeat(Number.MAX_VALUE);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");

    expect(() => {
        "foo".repeat(2 ** 64);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");

    expect(() => {
        "a".repeat(2 ** 32 - 1);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");

    expect(() => {
        "a".repeat(2 ** 30 - 1);
    }).toThrowWithMessage(RangeError, "repeat count must not overflow");
});

test("UTF-16", () => {
    expect("😀".repeat(0)).toBe("");
    expect("😀".repeat(1)).toBe("😀");
    expect("😀".repeat(10)).toBe("😀😀😀😀😀😀😀😀😀😀");
});

test("many counts", () => {
    for (const string of ["", "a", "abc", "é!", "Ω and more", "a string that is longer than most"]) {
        let expected = "";
        for (let count = 0; count < 40; ++count) {
            expect(string.repeat(count)).toBe(expected);
            expected += string;
        }
    }
});

test("repeated strings around the inline storage limits", () => {
    for (const pattern of ["x", "é", "øa", "abc", "あ", "\ud800", "🙂"]) {
        let expected = "";
        for (let count = 0; count <= 34; ++count) {
            expect(pattern.repeat(count)).toBe(expected);
            expected += pattern;
        }
    }
});

test("long repetitions retain the pattern through indexed reads and flattening", () => {
    for (const pattern of ["x", "é", "abc", "あ雪", "😀", "\ud800", "A".repeat(32).concat("!", "B".repeat(32))]) {
        const expected = Array(2050).fill(pattern).join("");
        for (const index of [0, 1, 1024, expected.length - 1]) {
            const string = pattern.repeat(1025).repeat(2);
            expect(string.length).toBe(expected.length);
            expect(string.charCodeAt(index)).toBe(expected.charCodeAt(index));
            expect(string.charCodeAt(index)).toBe(expected.charCodeAt(index));
            expect(string).toBe(expected);
        }

        const repeated = pattern.repeat(2050);
        const object = { [repeated]: 42 };
        expect(object[expected]).toBe(42);
        expect(pattern.repeat(2050).slice(3, -1)).toBe(expected.slice(3, -1));
        expect(pattern.repeat(2050).concat("!")).toBe(expected + "!");
    }
});
