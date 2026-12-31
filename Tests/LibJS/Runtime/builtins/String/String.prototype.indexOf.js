test("basic functionality", () => {
    expect(String.prototype.indexOf).toHaveLength(1);

    var s = "hello friends";

    expect(s.indexOf("friends")).toBe(6);
    expect(s.indexOf("enemies")).toBe(-1);

    expect(s.indexOf("friends", 0)).toBe(6);
    expect(s.indexOf("enemies", 0)).toBe(-1);

    expect(s.indexOf("friends", 4)).toBe(6);
    expect(s.indexOf("friends", 6)).toBe(6);
    expect(s.indexOf("friends", 7)).toBe(-1);
    expect(s.indexOf("friends", 8)).toBe(-1);

    expect(s.indexOf("enemies", 2)).toBe(-1);
    expect(s.indexOf("enemies", 7)).toBe(-1);

    expect(s.indexOf("e")).toBe(1);
    expect(s.indexOf("e", 0)).toBe(1);
    expect(s.indexOf("e", 2)).toBe(9);
});

test("UTF-16", () => {
    var s = "😀";
    expect(s.indexOf("😀")).toBe(0);
    expect(s.indexOf("\ud83d")).toBe(0);
    expect(s.indexOf("\ude00")).toBe(1);
    expect(s.indexOf("a")).toBe(-1);
});

test("one-unit searches in repeated and concatenated strings", () => {
    const pattern = "ab雪\ud800é\udc00";
    const left = pattern.repeat(512);
    const right = ("a".repeat(1024) + "b").repeat(2);
    const string = left.concat(right);
    expect(string.indexOf("雪")).toBe(2);
    expect(string.lastIndexOf("雪")).toBe(left.length - 4);
    expect(string.lastIndexOf("b")).toBe(string.length - 1);
    expect(string.indexOf("\udc00")).toBe(5);
    expect(string.lastIndexOf("\ud800")).toBe(left.length - 3);
    expect(string.includes("é")).toBeTrue();
    expect(string.includes("x")).toBeFalse();
    expect(right.concat(left).indexOf("雪")).toBe(right.length + 2);
    expect(left.lastIndexOf("é")).toBe(left.length - 2);
    expect(right.indexOf("b")).toBe(1024);
    expect(string.indexOf("雪", 3)).toBe(8);
    expect(string.lastIndexOf("雪", 1)).toBe(-1);
    expect(left.concat(right).lastIndexOf("\udc00a")).toBe(left.length - 1);
});
