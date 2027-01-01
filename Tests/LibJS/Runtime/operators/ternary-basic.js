test("basic functionality", () => {
    const x = 1;

    expect(x === 1 ? true : false).toBeTrue();
    expect(x ? x : 0).toBe(x);
    expect(1 < 2 ? true : false).toBeTrue();
    expect(0 ? 1 : 1 ? 10 : 20).toBe(10);
    expect(0 ? (1 ? 1 : 10) : 20).toBe(20);
});

test("object values", () => {
    const o = {};
    o.f = true;
    expect(o.f ? true : false).toBeTrue();
    expect(1 ? o.f : null).toBeTrue();
});

test("issue #4409, '?.' followed by decimal digit", () => {
    expect("false?.1:.2").toEvalTo(0.2);
});

test("returning a nested conditional evaluates only the selected arm", () => {
    const log = [];
    const select = (a, b) => (a ? (b ? log.push("first") : log.push("second")) : log.push("third"));
    expect(select(true, false)).toBe(1);
    expect(select(false, true)).toBe(2);
    expect(select(true, true)).toBe(3);
    expect(log).toEqual(["second", "third", "first"]);
});

test("returning a conditional still runs finally and closes the iterator", () => {
    const log = [];
    function* values() {
        try {
            yield 42;
        } finally {
            log.push("close");
        }
    }

    function choose(condition) {
        for (const value of values()) {
            try {
                return condition ? value : -value;
            } finally {
                log.push("finally");
            }
        }
    }

    expect(choose(true)).toBe(42);
    expect(choose(false)).toBe(-42);
    expect(log).toEqual(["finally", "close", "finally", "close"]);
});

test("a returned logical expression keeps its short-circuit value", () => {
    const choose = (a, b, c, d) => a && (b ? c : d);
    expect(choose(0, true, 1, 2)).toBe(0);
    expect(choose(1, true, 1, 2)).toBe(1);
    expect(choose(1, false, 1, 2)).toBe(2);
});
