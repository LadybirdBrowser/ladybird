// Where matching runs into the backtracking limit after a match, @@replace throws an InternalError. By then the steps
// have set lastIndex to 0 before the first match and to the end of each match after it, and the legacy static
// properties to those of the match.
const input = "cx" + "a".repeat(32) + "!";

function expectStateAfterTheMatch(regexp) {
    expect(regexp.lastIndex).toBe(1);
    expect(RegExp.$1).toBe("c");
    expect(RegExp.$2).toBe("");
    expect(RegExp.lastMatch).toBe("c");
    expect(RegExp.lastParen).toBe("");
    expect(RegExp.leftContext).toBe("");
    expect(RegExp.rightContext).toBe(input.slice(1));
    expect(RegExp.input).toBe(input);
}

test("a string replacement, with a string lastIndex", () => {
    const regexp = /(c)|x(?:(a|aa)+)+b/gu;
    regexp.lastIndex = "abc";
    /(z)/.exec("z");
    expect(() => regexp[Symbol.replace](input, "Q")).toThrowWithMessage(
        InternalError,
        "Regular expression backtrack limit exceeded"
    );
    expectStateAfterTheMatch(regexp);
});

test("a function replacement, with a string lastIndex", () => {
    const regexp = /(c)|x(?:(a|aa)+)+b/gu;
    regexp.lastIndex = "abc";
    /(z)/.exec("z");
    let calls = 0;
    expect(() => regexp[Symbol.replace](input, () => ++calls)).toThrowWithMessage(
        InternalError,
        "Regular expression backtrack limit exceeded"
    );
    expect(calls).toBe(0);
    expectStateAfterTheMatch(regexp);
});
