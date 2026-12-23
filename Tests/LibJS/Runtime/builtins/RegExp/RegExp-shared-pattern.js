test("RegExp objects of one pattern keep their own state", () => {
    const first = new RegExp("a(b)?", "g");
    const second = new RegExp("a(b)?", "g");
    expect(first).not.toBe(second);
    expect(first.exec("ab a").index).toBe(0);
    expect(first.lastIndex).toBe(2);
    expect(second.lastIndex).toBe(0);
    expect(second.exec("ab a")[1]).toBe("b");
    expect(first.exec("ab a").index).toBe(3);
});

test("one pattern with different flags", () => {
    expect(new RegExp("A").test("a")).toBeFalse();
    expect(new RegExp("A", "i").test("a")).toBeTrue();
    expect(new RegExp("A").test("a")).toBeFalse();
    expect(new RegExp("(a)").exec("ba").indices).toBeUndefined();
    expect(new RegExp("(a)", "d").exec("ba").indices[1]).toEqual([1, 2]);
    expect(new RegExp("(a)").exec("ba").indices).toBeUndefined();
});

test("a pattern that is invalid only with some flags", () => {
    expect(new RegExp("\\-").test("-")).toBeTrue();
    for (let i = 0; i < 2; ++i) {
        expect(() => {
            new RegExp("\\-", "u");
        }).toThrow(SyntaxError);
    }
    expect(new RegExp("\\-").test("-")).toBeTrue();
});

test("compile() replaces the pattern of one object only", () => {
    const first = new RegExp("a");
    const second = new RegExp("a");
    first.compile("b");
    expect(first.test("a")).toBeFalse();
    expect(first.test("b")).toBeTrue();
    expect(second.test("a")).toBeTrue();
});
