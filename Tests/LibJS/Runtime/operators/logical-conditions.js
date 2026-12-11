test("short-circuiting in an if condition", () => {
    function choose(a, b) {
        let calls = 0;
        if (a && (++calls, b)) return "both " + calls;
        if (a || (++calls, b)) return "one " + calls;
        return "neither " + calls;
    }
    expect(choose(0, null)).toBe("neither 1");
    expect(choose("", {})).toBe("one 1");
    expect(choose([], false)).toBe("one 1");
    expect(choose(1, "yes")).toBe("both 1");
});

test("conditional expressions preserve earlier operands across both arms", () => {
    function choose(a, b) {
        let x = 10;
        const sum = x + (a && (x = b) ? ++x : --x);
        return sum + (a || (x = b) ? x : -1);
    }
    expect(choose(true, 2)).toBe(16);
    expect(choose(true, 0)).toBe(8);
    expect(choose(false, 2)).toBe(21);
    expect(choose(false, 0)).toBe(18);
});

test("an if statement resets completion on a short circuit", () => {
    expect(eval("42; if (false && neverCalled()) 1;")).toBeUndefined();
    expect(eval("42; if (true || neverCalled()) {}")).toBeUndefined();
});
