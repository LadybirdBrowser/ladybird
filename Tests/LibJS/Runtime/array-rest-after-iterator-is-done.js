function countingIterable(length, log) {
    let index = 0;
    return {
        [Symbol.iterator]() {
            return this;
        },
        next() {
            log.push("next");
            if (index >= length) return { done: true };
            return { done: false, value: index++ };
        },
        return() {
            log.push("return");
            return {};
        },
    };
}

test("a rest element after the iterator is done is empty, without another step", () => {
    let log = [];
    let [a, ...r] = countingIterable(0, log);
    expect(a).toBeUndefined();
    expect(r).toEqual([]);
    expect(log).toEqual(["next"]);

    log = [];
    let [b, c, ...s] = countingIterable(1, log);
    expect([b, c, s]).toEqual([0, undefined, []]);
    expect(log).toEqual(["next", "next"]);

    log = [];
    let [, ...t] = countingIterable(0, log);
    expect(t).toEqual([]);
    expect(log).toEqual(["next"]);

    log = [];
    const o = {};
    [a, ...o.t] = countingIterable(0, log);
    expect(o.t).toEqual([]);
    expect(log).toEqual(["next"]);
});

test("a rest element takes what is left of the iterator", () => {
    const log = [];
    let [a, ...r] = countingIterable(3, log);
    expect([a, r]).toEqual([0, [1, 2]]);
    expect(log).toEqual(["next", "next", "next", "next"]);
});

test("a rest element after an array is done is empty", () => {
    let [a, b, ...r] = [1];
    expect([a, b, r]).toEqual([1, undefined, []]);
    [a, ...r] = [];
    expect([a, r]).toEqual([undefined, []]);
    [a, ...r] = [1, 2, 3];
    expect([a, r]).toEqual([1, [2, 3]]);
});

test("an error from a step of a rest element does not close the iterator", () => {
    const log = [];
    let steps = 0;
    const iterable = {
        [Symbol.iterator]() {
            return this;
        },
        next() {
            if (++steps === 2) throw new Error("next");
            return { done: false, value: steps };
        },
        return() {
            log.push("return");
            return {};
        },
    };
    expect(() => {
        let [a, ...r] = iterable;
    }).toThrowWithMessage(Error, "next");
    expect(log).toEqual([]);
});
