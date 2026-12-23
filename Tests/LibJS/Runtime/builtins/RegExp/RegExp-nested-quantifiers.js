const nested = (depth, body, quantifier, open = "(?:") => open.repeat(depth) + body + (")" + quantifier).repeat(depth);

test("nested quantifiers compile and match", () => {
    for (const quantifier of ["+", "+?", "{2,}", "{1,2}", "{1,3}?"]) {
        expect(new RegExp(`^${nested(200, "a", quantifier)}`).test("b")).toBeFalse();
    }
    for (const quantifier of ["*", "?", "{0,2}", "{0,2}?"]) {
        expect(new RegExp(`^${nested(200, "a", quantifier)}$`).test("a")).toBeTrue();
        expect(new RegExp(`^${nested(200, "a", quantifier)}`).test("b")).toBeTrue();
    }
    expect(new RegExp(`^${nested(500, "a", "+")}$`).test("aaa")).toBeTrue();
    expect(new RegExp(`^${nested(500, "a", "+")}$`).test("")).toBeFalse();
    expect(new RegExp(nested(100, "a", "+", "(")).exec("baa")[100]).toBe("a");
});

test("nested counts multiply", () => {
    const regex = /^(?:(?:(?:a|b){20}){20}){20}$/;
    expect(regex.test("ab".repeat(4000))).toBeTrue();
    expect(regex.test("ab".repeat(4000) + "a")).toBeFalse();
    expect(regex.test("ab".repeat(4000).slice(1))).toBeFalse();
    expect(/^(?:(?:a|b){999}){999,}$/.test("a".repeat(999 * 999))).toBeTrue();
});

test("the body of a large repetition matches as that of a small one does", () => {
    // The alternative that never matches makes the body too large to copy.
    const large = `|${"[xy]".repeat(1000)}`;
    for (const [body, quantifier, string] of [
        ["(a)|(b)", "+", "ab"],
        ["(a)|(b)", "+?", "ab"],
        ["(a)|(b)", "{2}", "ab"],
        ["(a)|(b)", "{1,2}", "aba"],
        ["(a)|(b)", "{2,}", "abab"],
        ["(a?)", "+", ""],
        ["(a?)", "+", "aa"],
        ["(a?)", "{3}", "a"],
        ["(a?)", "{2,4}?", "aaa"],
        ["(a*?)", "{2,}", "aaa"],
    ]) {
        for (const end of ["", "$"]) {
            const small = new RegExp(`^(?:${body})${quantifier}${end}`).exec(string);
            expect(new RegExp(`^(?:${body}${large})${quantifier}${end}`).exec(string)).toEqual(small);
        }
    }
});

test("long exact counts use up the backtrack limit", () => {
    const input = "a".repeat(204999) + "xd";
    expect(() => /(?:a{5000}|a{5000})*d/y.exec(input)).toThrow(InternalError);
    expect(() => /(?:a{5000}?|a{5000}?)*d/y.exec(input)).toThrow(InternalError);
});

test("deeply nested capturing groups", () => {
    const depth = 1000;
    const match = new RegExp(`^${nested(depth, "a", "+", "(")}$`).exec("a");
    expect(match).toHaveLength(depth + 1);
    expect(match[1]).toBe("a");
    expect(match[depth]).toBe("a");
});

test("a repetition clears the captures of all groups inside it", () => {
    const string = "abcab";
    expect(/(?:(a)|(b)|((c)))+/.exec(string)).toEqual(["abcab", undefined, "b", undefined, undefined]);
    expect(/(x)?(?:(a)|(b)|((c)))+/.exec("x" + string)).toEqual(["xabcab", "x", undefined, "b", undefined, undefined]);
    expect(/(?:(a)|(b)|((c))){2,4}?a/.exec(string)).toEqual(["abca", undefined, undefined, "c", "c"]);
});

test("clearing many captures uses up the backtrack limit", () => {
    const groups = "()".repeat(5000);
    const input = "a".repeat(40) + "!";
    for (const flags of ["", "u"]) {
        expect(() => new RegExp(`^(?:a|a|b${groups})*$`, flags).exec(input)).toThrow(InternalError);
    }
});

test("large repetitions are found in the middle of a string", () => {
    const body = "[ab]".repeat(600);
    const string = "ab".repeat(600);
    for (const pattern of [
        `(?:${body}){2}`,
        `(?:${body}){2,}`,
        `(${body}){1,2}`,
        `(?:|${body}){2}c`,
        `\\b(?:${body}){2}`,
    ]) {
        expect(new RegExp(pattern).exec(`xyz ${string}c`).index).toBe(4);
    }
    expect(new RegExp(`(?:^${body}|${body}){2}`).exec(string).index).toBe(0);
    expect(new RegExp(`(?:^${body}){1,2}`).exec("x" + string)).toBeNull();
});
