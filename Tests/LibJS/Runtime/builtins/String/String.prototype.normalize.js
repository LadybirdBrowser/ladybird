test("Function length is 0", () => {
    expect(String.prototype.normalize).toHaveLength(0);
});

test("Function name is normalize", () => {
    expect(String.prototype.normalize.name).toBe("normalize");
});

test("Type is function", () => {
    expect(typeof String.prototype.normalize).toBe("function");
});

test("Invalid form throws", () => {
    expect(() => "foo".normalize("bar")).toThrowWithMessage(
        RangeError,
        "The normalization form must be one of NFC, NFD, NFKC, NFKD. Got 'bar'"
    );
    expect(() => "foo".normalize("NFC1")).toThrowWithMessage(
        RangeError,
        "The normalization form must be one of NFC, NFD, NFKC, NFKD. Got 'NFC1'"
    );
    expect(() => "foo".normalize(null)).toThrowWithMessage(
        RangeError,
        "The normalization form must be one of NFC, NFD, NFKC, NFKD. Got 'null'"
    );
});

test("Invalid object throws", () => {
    expect(() => String.prototype.normalize.call(undefined)).toThrowWithMessage(
        TypeError,
        "undefined cannot be converted to an object"
    );
    expect(() => String.prototype.normalize.call(null)).toThrowWithMessage(
        TypeError,
        "null cannot be converted to an object"
    );
});

test("Normalization works", () => {
    var s = "\u1E9B\u0323";

    expect(s.normalize("NFC")).toBe("\u1E9B\u0323");
    expect(s.normalize("NFD")).toBe("\u017F\u0323\u0307");
    expect(s.normalize("NFKC")).toBe("\u1E69");
    expect(s.normalize("NFKD")).toBe("\u0073\u0323\u0307");
});

test("Default parameter is NFC", () => {
    var s = "\u1E9B\u0323";

    expect(s.normalize("NFC")).toBe(s.normalize());
    expect(s.normalize("NFC")).toBe(s.normalize(undefined));
});

test("form conversion precedes the quick check", () => {
    let calls = 0;
    const form = {
        toString() {
            ++calls;
            return "NFD";
        },
    };
    expect("plain".normalize(form)).toBe("plain");
    expect("é".normalize(form)).toBe("e\u0301");
    expect(calls).toBe(2);
    expect(() => "".normalize("nfc")).toThrow(RangeError);
});

test("normalization after a long normalized prefix", () => {
    const latin1 = String.fromCharCode(...Array.from({ length: 256 }, (_, i) => i));
    expect(latin1.normalize()).toBe(latin1);
    expect("雪".concat(latin1).slice(1).normalize("NFC")).toBe(latin1);
    expect("\u00a0".normalize("NFKC")).toBe(" ");
    for (const prefix of ["a", "あ", "😀", "\ud800", "e\u0301"]) {
        const input = prefix.repeat(129);
        expect((input + "A\u030a").normalize()).toBe(prefix.normalize().repeat(129) + "Å");
        expect((input + "Å").normalize("NFD")).toBe(prefix.normalize("NFD").repeat(129) + "A\u030a");
    }
});

test("normalization of repeated text and composition across repetitions", () => {
    for (const form of ["NFC", "NFKC", "NFD", "NFKD"]) {
        const input = "雪a日".repeat(1024);
        const result = input.normalize(form);
        expect(getStringExternalMemorySize(input)).toBe(0);
        expect(result).toBe(input);
    }
    expect("\u0301e".repeat(1024).normalize()).toBe("\u0301" + "é".repeat(1023) + "e");
    expect("\u1161\u1100".repeat(1024).normalize()).toBe("\u1161" + "가".repeat(1023) + "\u1100");
});

test("quick checks fall back for combining marks and compatibility characters", () => {
    for (const length of [0, 7, 8, 15, 16, 31, 32, 63, 64, 127, 128, 129]) {
        const prefix = "日本語한글".repeat(26).slice(0, length);
        expect((prefix + "か\u3099").normalize()).toBe(prefix + "が");
        expect((prefix + "ハ\u309a").normalize()).toBe(prefix + "パ");
        expect((prefix + "\u302b\u302a").normalize()).toBe(prefix + "\u302a\u302b");
        expect((prefix + "\u037e\u0387\u2000").normalize()).toBe(prefix + ";·\u2002");
        expect((prefix + "\uf900").normalize()).toBe(prefix + "\u8c48");
        expect((prefix + "각").normalize("NFD")).toBe(prefix.normalize("NFD") + "\u1100\u1161\u11a8");
        expect((prefix + "\u00be\u0132").normalize("NFKC")).toBe(prefix + "3\u20444IJ");
    }
});

test("a combining mark may change the last starter of a normalized prefix", () => {
    for (const length of [7, 8, 31, 32, 127, 128, 129, 255, 256, 511, 4096]) {
        const prefix = "雪".repeat(length - 1);
        const input = prefix + "A\u030a\u0301";
        expect(input.normalize("NFC")).toBe(prefix + "Ǻ");
        expect(input.normalize("NFKC")).toBe(prefix + "Ǻ");
        expect(input.normalize("NFD")).toBe(input);
        expect((prefix + "𐀀e\u0301").normalize()).toBe(prefix + "𐀀é");
    }
});
