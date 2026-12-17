function recorder() {
    const log = [];
    const record = (name, value) => {
        log.push(name);
        return value;
    };
    return { log, record };
}

test("operands of discarded logical expressions", () => {
    const { log, record } = recorder();
    record("a", 0) && record("b", 1);
    record("c", 1) && record("d", 0) && record("e", 1);
    record("f", 0) || record("g", 1) || record("h", 1);
    record("i", null) ?? record("j", 1);
    record("k", 0) ?? record("l", 1);
    (record("m", 0) && record("n", 1)) || record("o", 1);
    (record("p", 1) && record("q", 1), record("r", 1));
    void (record("s", 1) || record("t", 1));
    expect(log.join("")).toBe("acdfgijkmopqrs");
});

test("arms of discarded conditional expressions", () => {
    const { log, record } = recorder();
    record("a", 1) ? record("b") : record("c");
    record("d", 0) ? record("e") : record("f", 0) ? record("g") : record("h");
    record("i", 1) && record("j", 0) ? record("k") : (record("l"), record("m"));
    void (record("n", 1) ? record("o", 1) && record("p") : record("q"));
    for (record("r", 1) ? record("s") : 0; log.length < 16; record("t", 0) || record("u")) {}
    expect(log.join("")).toBe("abdfhijlmnoprstu");
});

test("conversions and throws still happen", () => {
    const { log, record } = recorder();
    const object = { valueOf: () => record("v", 1) };
    object < 2;
    object < 2 && object > 2;
    object == 1 || record("x");
    void (object < 2 ? object + 1 : 0);
    expect(log.join("")).toBe("vvvvvv");

    expect(() => {
        missing || 1;
    }).toThrow(ReferenceError);
    expect(() => {
        null ?? missing;
    }).toThrow(ReferenceError);
    expect(() => {
        1 ? missing : 0;
    }).toThrow(ReferenceError);
    expect(() => {
        0 && missing;
        1 || missing;
        1 ?? missing;
        0 ? missing : 0;
    }).not.toThrow();
});

test("updates and assignments in discarded expressions", () => {
    let local = 0;
    const object = { n: "1" };
    local++ && local++;
    local-- || local--;
    local ? object.n++ : object.n--;
    ((local++, local++), local++);
    expect(local).toBe(3);
    expect(object.n).toBe(0);

    local && (local = 0);
    local || (local = 7);
    local ?? (local = 8);
    expect(local).toBe(7);
});

test("values that are not discarded next to ones that are", () => {
    let a = 1;
    expect((a && 0, a || 5)).toBe(1);
    expect((a ? 2 : 3, a ? 4 : 5)).toBe(4);
    expect(a + (a && (a = 10), a)).toBe(11);
    expect(a + (a ? ((a = 20), 1) : 0) + a).toBe(31);
    expect(void (a && 1)).toBeUndefined();
    expect((() => a && a < 30)()).toBeTrue();
    expect((a < 30 && a > 5 ? a < 30 : a) || 0).toBeTrue();
});

test("completion values", () => {
    const evaluate = eval;
    expect(evaluate("1 && 2")).toBe(2);
    expect(evaluate("0 || null")).toBeNull();
    expect(evaluate("null ?? 3")).toBe(3);
    expect(evaluate("1 < 2 && 3 > 4")).toBeFalse();
    expect(evaluate("1 ? 2 : 3")).toBe(2);
    expect(evaluate("0 ? 2 : 0 ? 3 : 4")).toBe(4);
    expect(evaluate("(1, 2 && 3)")).toBe(3);
    expect(evaluate("var completion = 1; completion++")).toBe(1);
    expect(evaluate("completion && completion++")).toBe(2);
    expect(evaluate("1; if (completion && 0) {}")).toBeUndefined();
    expect(evaluate("1; if ((completion || 0)) { 5 || 6 }")).toBe(5);
    expect(evaluate("for (completion = 0; completion < 2; completion++ || 9) completion && 8")).toBe(8);
    expect(evaluate("do { completion ? 'yes' : 'no' } while (0)")).toBe("yes");
});

test("discarded results around yield and await", () => {
    function* generator(a) {
        (yield 1) && (yield 2);
        (yield 3) ? yield 4 : yield 5;
        return a + ((yield 6) || a, a);
    }
    const iterator = generator(10);
    const values = [iterator.next().value];
    for (const sent of [0, 1, 1, 1]) values.push(iterator.next(sent).value);
    const last = iterator.next(0);
    expect(values).toEqual([1, 3, 4, 6, 20]);
    expect(last.done).toBeTrue();

    const log = [];
    (async () => {
        (await 0) || log.push("a");
        (await 1) ? log.push("b") : log.push("c");
    })();
    runQueuedPromiseJobs();
    expect(log).toEqual(["a", "b"]);
});

test("logical tests of loops", () => {
    const { log, record } = recorder();
    let i = 0;
    while (record("a", i < 2) && record("b", i !== 5)) i++;
    do i--;
    while (record("c", i > 1) || record("d", i === 1));
    for (let j = 0; record("e", j < 2) && record("f", true); j++) i++;
    for (let j = 0; record("g", j > 5) || record("h", j < 1); j++) i++;
    expect(log.join("")).toBe("ababacdcdefefeghgh");
    expect(i).toBe(3);
});

test("logical tests after a comma", () => {
    const { log, record } = recorder();
    if ((record("a", 0), record("b", 1) && record("c", 1))) log.push("d");
    if ((record("e", 1), record("f", 0) && record("g", 1))) log.push("h");
    expect((record("i", 0), record("j", 0) || record("k", 1)) ? "yes" : "no").toBe("yes");
    expect(eval("1; if ((0, 2 && 0)) 3;")).toBeUndefined();
    let i = 0;
    while ((record("l", 0), i < 2 && record("m", 1))) i++;
    expect(log.join("")).toBe("abcdefijklmlml");
    expect(i).toBe(2);
});
