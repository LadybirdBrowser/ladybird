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

test("chains preserve the first short-circuit value", () => {
    let calls = 0;
    function last() {
        calls++;
        return "last";
    }
    const and = (a, b) => a && b && last();
    const or = (a, b) => a || b || last();
    const coalesce = (a, b) => a ?? b ?? last();
    expect(and(0, "")).toBe(0);
    expect(and(1, "")).toBe("");
    expect(or("first", 2)).toBe("first");
    expect(or(0, 2)).toBe(2);
    expect(coalesce(false, 2)).toBeFalse();
    expect(coalesce(undefined, 0)).toBe(0);
    expect(calls).toBe(0);
    expect(and(1, 2)).toBe("last");
    expect(or(0, "")).toBe("last");
    expect(coalesce(null, undefined)).toBe("last");
    expect(calls).toBe(3);
});

test("nested branches preserve earlier values and the selected result", () => {
    function choose(x, y, z) {
        return [x, x ? (y ?? (x = z)) : y && (x = z), x];
    }

    expect(choose(1, 0, 3)).toEqual([1, 0, 1]);
    expect(choose(1, null, 3)).toEqual([1, 3, 3]);
    expect(choose(0, false, 3)).toEqual([0, false, 0]);
    expect(choose(0, true, 3)).toEqual([0, 3, 3]);
});
