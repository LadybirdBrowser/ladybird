function nearLimit(chunk, count) {
    let result = "";
    for (let i = 0; i < count; ++i) result = result + result + chunk;
    return result;
}

test("HTML tags and attributes count toward the maximum string length", () => {
    const string = nearLimit("xx", 29);
    expect(string.length).toBe(2 ** 30 - 2);
    expect(() => string.bold()).toThrowWithMessage(RangeError, "string size must not overflow");
    expect(() => "".anchor(string)).toThrowWithMessage(RangeError, "string size must not overflow");

    const contents = nearLimit("x".repeat(32), 25);
    expect(() => contents.link('"""')).toThrowWithMessage(RangeError, "string size must not overflow");
    const attribute = {
        toString() {
            throw new TypeError();
        },
    };
    expect(() => string.anchor(attribute)).toThrow(TypeError);
});

test("string representations include their separators and tags", () => {
    const string = nearLimit("xx", 29);
    expect(() => Array.prototype.toString.call({ join: null, [Symbol.toStringTag]: string })).toThrow(RangeError);
    expect(() => ["x", string].toLocaleString()).toThrow(RangeError);
    expect(() => Error.prototype.toString.call({ name: string, message: "x" })).toThrow(RangeError);
    expect(() => RegExp.prototype.toString.call({ source: "x", flags: string })).toThrow(RangeError);
});

test("compatibility decomposition can exceed the maximum string length", () => {
    const string = "\ufdfa".repeat(60_000_000);
    expect(() => string.normalize("NFKD")).toThrowWithMessage(RangeError, "string size must not overflow");
});
