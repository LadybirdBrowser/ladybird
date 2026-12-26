test("adding strings", () => {
    expect("" + "").toBe("");
    expect("ab" + "").toBe("ab");
    expect("" + "cd").toBe("cd");
    expect("ab" + "cd").toBe("abcd");
});

test("oversized deferred concatenations throw", () => {
    let string = "abcdefgh";
    for (let i = 0; i < 26; ++i) string = string + string;
    expect(string.length).toBe(2 ** 29);

    expect(() => string + string).toThrowWithMessage(RangeError, "Invalid string length");
    expect(() => string.concat(string)).toThrowWithMessage(RangeError, "Invalid string length");
    expect(() => `${string}${string}`).toThrowWithMessage(RangeError, "Invalid string length");

    let suffix = "ab";
    for (let i = 0; i < 28; ++i) {
        string += suffix;
        suffix += suffix;
    }
    expect(string.length).toBe(2 ** 30 - 2);
    expect((string + "").length).toBe(2 ** 30 - 2);
    expect(("" + string).length).toBe(2 ** 30 - 2);
    expect(() => string + "a").toThrowWithMessage(RangeError, "Invalid string length");
    expect(() => "a" + string).toThrowWithMessage(RangeError, "Invalid string length");
    expect(() => string.concat("a")).toThrowWithMessage(RangeError, "Invalid string length");
});

test("join and JSON.stringify count separators, quotes, and preceding output", () => {
    // Keep the string as a rope so the length checks do not require a gigabyte of storage.
    let string = "abcd";
    for (let i = 0; i < 27; ++i) string = string + string + "abcd";
    expect(string.length).toBe(2 ** 30 - 4);

    expect(() => ["ab", string].join(",")).toThrow(RangeError);
    expect(() => JSON.stringify([string])).toThrow(RangeError);
    expect(() => JSON.stringify({ key: string })).toThrow(RangeError);
    expect(() => JSON.stringify(string + "a")).toThrow(RangeError);
    expect(JSON.stringify({ key: string }, (key, value) => (key === "key" ? undefined : value))).toBe("{}");
});

test("JSON.stringify stops once the text is too long", () => {
    let string = "abcd";
    for (let i = 0; i < 27; ++i) string = string + string + "abcd";

    let array = 0;
    let object = 0;
    for (let i = 0; i < 60; ++i) {
        array = [array, array];
        object = { a: object, b: object };
    }
    expect(() => JSON.stringify([string, array])).toThrow(RangeError);
    expect(() => JSON.stringify({ key: string, object })).toThrow(RangeError);
});

test("adding strings with non-strings", () => {
    expect("a" + 1).toBe("a1");
    expect(1 + "a").toBe("1a");
    expect("a" + {}).toBe("a[object Object]");
    expect({} + "a").toBeNaN();
    expect("a" + []).toBe("a");
    expect([] + "a").toBe("a");
    expect("a" + NaN).toBe("aNaN");
    expect(NaN + "a").toBe("NaNa");
    expect(Array(16).join([[][[]] + []][+[]][++[+[]][+[]]] - 1) + " Batman!").toBe(
        "NaNNaNNaNNaNNaNNaNNaNNaNNaNNaNNaNNaNNaNNaNNaN Batman!"
    );
});

test("adding strings to a number with a 25-character decimal representation", () => {
    const number = -0.0000010000000000000002;
    for (const text of ["", "abcdefg", "abcdefgh", "é"]) {
        expect(number + text).toBe("-0.0000010000000000000002" + text);
        expect(text + number).toBe(text + "-0.0000010000000000000002");
    }
});

test("adding strings with dangling surrogates", () => {
    expect("\ud834" + "").toBe("\ud834");
    expect("" + "\udf06").toBe("\udf06");
    expect("\ud834" + "\udf06").toBe("𝌆");
    expect("\ud834" + "\ud834").toBe("\ud834\ud834");
    expect("\udf06" + "\udf06").toBe("\udf06\udf06");
    expect("\ud834a" + "\udf06").toBe("\ud834a\udf06");
    expect("\ud834" + "a\udf06").toBe("\ud834a\udf06");
});

test("length of concatenated strings", () => {
    expect(("item " + 1023).length).toBe(9);
    expect(("\ud834" + "\udf06" + "abcdefgh").length).toBe(10);

    const source = "abcdefghijklmnop";
    expect((source.slice(3) + source.slice(0, 5) + "xyz").length).toBe(21);

    const left = "abcdefgh" + "ijklmnop";
    const right = "qrstuvwx" + "yz";
    expect((left + right).length).toBe(26);
    expect(left + right).toBe("abcdefghijklmnopqrstuvwxyz");

    let string = "";
    for (let i = 0; i < 1000; i++) {
        string += "ab";
        expect(string.length).toBe((i + 1) * 2);
    }
    expect(string).toBe("ab".repeat(1000));
});
