test("large counts repeat exactly that often", () => {
    const count = 100_001;
    const exact = new RegExp(`^(?:ab|c){${count}}$`);
    const atMost = new RegExp(`^(?:ab|c){0,${count}}$`);
    const atLeast = new RegExp(`^(?:ab|c){${count},}$`);
    const results = [];
    for (const length of [count - 1, count, count + 1]) {
        const string = "ab".repeat(length);
        results.push([exact.test(string), atMost.test(string), atLeast.test(string)]);
    }
    expect(results).toEqual([
        [false, true, false],
        [true, true, true],
        [false, false, true],
    ]);
});

test("required repetitions can be empty", () => {
    expect(/^(?:a?){100001}$/.test("")).toBeTrue();
    expect(/^(?:a?){100001,}$/.test("aaa")).toBeTrue();
    expect(/^(?:a?){100001}$/.test("b")).toBeFalse();
});

test("lazy optional repetitions try one more only after leaving the loop fails", () => {
    const match = /^(b{1,2}?|){0,3}?(?!b)/.exec("bbc");
    expect(match[0]).toBe("bb");
    expect(match[1]).toBe("b");
    expect(/^(b{1,2}?|){0,3}(?!b)/.exec("bbc")[1]).toBe("b");
});

test("optional repetitions that are empty do not count", () => {
    expect(/^(a?){0,3}/.exec("aa")).toEqual(["aa", "a"]);
    expect(/^(a?)?/.exec("")[1]).toBeUndefined();
    expect(/^(a?)??$/.exec("a")[1]).toBe("a");
});
