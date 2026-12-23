test("classes that match the empty string can be repeated", () => {
    expect(/(?:[\q{}])*/v.exec("a")[0]).toBe("");
    expect(/[\q{}]*/v.exec("a")[0]).toBe("");
    expect(/[\q{}]+/v.exec("a")[0]).toBe("");
    expect(/[\q{}]*?b/v.exec("ab")[0]).toBe("b");
    expect(/[\q{}]{2,}b/v.exec("ab")[0]).toBe("b");
    expect(/[\q{}]{0,100000000}b/v.exec("ab")[0]).toBe("b");
});

test("the other strings of such a class still match", () => {
    expect(/[\q{|ab}]*/v.exec("ababa")[0]).toBe("abab");
    expect(/[\q{|ab}c]+/v.exec("abcabx")[0]).toBe("abcab");
    expect(/^[\q{|ab}]{2,5}$/v.exec("ab")[0]).toBe("ab");
});

test("nested classes and set operations", () => {
    expect(/[[\q{}]]*/v.exec("a")[0]).toBe("");
    expect(/[\q{|a}&&\q{|b}]*/v.exec("a")[0]).toBe("");
    expect(/[\q{|a}--\q{a}]*/v.exec("a")[0]).toBe("");
    expect(/[\q{|a}--\q{}]*/v.exec("aa")[0]).toBe("aa");
});

test("an optional empty repetition leaves its group unset", () => {
    expect(/([\q{}])?/v.exec("a")[1]).toBeUndefined();
    expect(/([\q{}])*/v.exec("a")[1]).toBeUndefined();
    expect(/([\q{}])+/v.exec("a")[1]).toBe("");
});
