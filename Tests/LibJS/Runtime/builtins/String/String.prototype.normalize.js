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
