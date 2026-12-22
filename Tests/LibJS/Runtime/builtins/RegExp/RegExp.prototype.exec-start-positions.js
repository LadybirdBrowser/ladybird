// Matching skips start positions by the characters a match can begin with. These patterns begin with a matcher for
// most characters, and only what follows rules start positions out.

const matches = (regexp, string, lastIndex = 0) => {
    regexp.lastIndex = lastIndex;
    const result = regexp.exec(string);
    return result === null ? null : [result.index, ...result];
};

test("a trailing whitespace trim that skips escaped characters", () => {
    const rtrim = /^[\x20\t\r\n\f]+|((?:^|[^\\])(?:\\.)*)[\x20\t\r\n\f]+$/g;
    expect(matches(rtrim, ".ember-view ")).toEqual([10, "w ", "w"]);
    expect(matches(rtrim, "  li")).toEqual([0, "  ", undefined]);
    expect(matches(rtrim, "a.b")).toBeNull();
    expect(matches(rtrim, "a\\  ")).toEqual([0, "a\\  ", "a\\ "]);
    expect(matches(rtrim, "\\  ")).toEqual([0, "\\  ", "\\ "]);
    expect(matches(rtrim, "ab \t")).toEqual([1, "b \t", "b"]);
    expect(matches(rtrim, "ab c ", 2)).toEqual([3, "c ", "c"]);
    expect(".ember-view ".replace(rtrim, "$1")).toBe(".ember-view");
    expect(" a\\  ".replace(rtrim, "$1")).toBe("a\\ ");
});

test("matches that end after the first character or at the end of the input", () => {
    expect(matches(/[a-z]\s*$/g, "ab")).toEqual([1, "b"]);
    expect(matches(/[a-z]\s+$/g, "ab")).toBeNull();
    expect(matches(/[a-z]\s+$/g, "ab ")).toEqual([1, "b "]);
    expect(matches(/[^a](\s|$)/g, "ab c")).toEqual([1, "b ", " "]);
    expect(matches(/[^a](\s|$)/g, "aab")).toEqual([2, "b", ""]);
    expect(matches(/[^x]\d?/g, "xxa1")).toEqual([2, "a1"]);
    expect(matches(/[^x]\d?/g, "xxa")).toEqual([2, "a"]);
});

test("assertions and backreferences after the first character", () => {
    expect(matches(/[^-]\b\d/g, "-a 1-b2")).toEqual([2, " 1"]);
    expect(matches(/[^-](?=\d)\w/g, "--x-y7")).toEqual([4, "y7"]);
    expect(matches(/(?<=a)[^x]\d/g, "b1 ac2")).toEqual([4, "c2"]);
    expect(matches(/\b[a-z]\d/g, "xa1 b2")).toEqual([4, "b2"]);
    expect(matches(/([a-z])\1/g, "abccd")).toEqual([2, "cc", "c"]);
    expect(matches(/[^x](a)\1/g, "xaa baa")).toEqual([4, "baa", "a"]);
});

test("case-insensitive and Unicode patterns", () => {
    expect(matches(/[^\\]S/gi, "\\sas")).toEqual([2, "as"]);
    expect(matches(/[^\\]s/gi, "a\u017f")).toBeNull();
    expect(matches(/[^\\]s/giu, "a\u017f")).toEqual([0, "a\u017f"]);
    expect(matches(/[^\\]k/giu, "\\ka\u212a")).toEqual([2, "a\u212a"]);
    expect(matches(/.\s/gu, "x\ud83d\ude00 y")).toEqual([1, "\ud83d\ude00 "]);
    expect(matches(/.\s/g, "x\ud83d\ude00 y")).toEqual([2, "\ude00 "]);
    expect(matches(/[^\\][\s--\t]/gv, "ab\tc d")).toEqual([3, "c "]);
});

test("multiline and sticky patterns", () => {
    expect(matches(/[a-z]\d$/gm, "a1x\nb2\nc3")).toEqual([4, "b2"]);
    expect(matches(/[^\\]\s*$/gm, "ab\ncd")).toEqual([1, "b"]);
    expect(matches(/[^\\]\s/y, "ab c", 1)).toEqual([1, "b "]);
    expect(matches(/[^\\]\s/y, "ab c", 0)).toBeNull();
});

test("characters outside ASCII may start or continue a match", () => {
    expect(matches(/[^\\]\s+$/g, "ab\u3000")).toEqual([1, "b\u3000"]);
    expect(matches(/[^\\]\u00e9/g, "\\\u00e9a\u00e9")).toEqual([2, "a\u00e9"]);
    expect(matches(/[^\\][\x20\t\r\n\f]+$/g, "\u00e9\u00e9 ")).toEqual([1, "\u00e9 "]);
    expect(matches(/.\d/g, "\u2028a\u20281\u00e92")).toEqual([4, "\u00e92"]);
});
