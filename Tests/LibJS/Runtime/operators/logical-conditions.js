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

test("a negated condition can also supply the result of a logical expression", () => {
    function choose(x, y) {
        return [!x && y, !x || y, !(x < y) && x, !(x < y) || y];
    }

    expect(choose(0, 2)).toEqual([2, true, false, 2]);
    expect(choose(3, 2)).toEqual([false, 2, 3, true]);
});

test("negating a comparison in a condition coerces its operands once", () => {
    let calls = 0;
    const value = {
        valueOf() {
            ++calls;
            return 2;
        },
    };

    let result;
    if (!(value < 1)) result = 42;
    expect(result).toBe(42);
    expect(calls).toBe(1);
});

test("negated tests keep the short-circuit order of a logical expression", () => {
    let calls = 0;
    function choose(x, y) {
        if (!x && !!(++calls, y)) return 1;
        return 2;
    }

    expect(choose(1, 1)).toBe(2);
    expect(calls).toBe(0);
    expect(choose(0, 1)).toBe(1);
    expect(choose(0, 0)).toBe(2);
    expect(calls).toBe(2);
});

test("negating a logical test reverses its short-circuit branch", () => {
    let calls = 0;
    function choose(a, b) {
        if (!(a || (++calls, b))) return 1;
        if (!(a && !b)) return 2;
        return 3;
    }

    expect(choose(true, false)).toBe(3);
    expect(choose(true, true)).toBe(2);
    expect(calls).toBe(0);
    expect(choose(false, false)).toBe(1);
    expect(choose(false, true)).toBe(2);
    expect(calls).toBe(2);
});
