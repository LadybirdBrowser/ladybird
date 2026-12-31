test("iterate over code points in a string that becomes flat during iteration", () => {
    const iterator = ("aé雪\udc00\ud800".repeat(256) + "b")[Symbol.iterator]();
    expect(iterator.next().value).toBe("a");
    gc();
    for (let i = 0; i < 256; ++i) {
        if (i !== 0) expect(iterator.next().value).toBe("a");
        for (const unit of ["é", "雪", "\udc00", "\ud800"]) expect(iterator.next().value).toBe(unit);
    }
    expect(iterator.next().value).toBe("b");
    expect(iterator.next().done).toBeTrue();
    expect(iterator.next().done).toBeTrue();
});

test("iterate over a pair spanning a concatenation boundary", () => {
    const iterator = ("a".repeat(128) + "\ud83d").concat("\ude03", "é".repeat(128))[Symbol.iterator]();
    for (let i = 0; i < 128; ++i) expect(iterator.next().value).toBe("a");
    expect(iterator.next().value).toBe("😃");
    expect(iterator.next().value).toBe("é");
});

test("reading a pair only needs one copy of a repeated string", () => {
    const string = "😃".repeat(1024);
    const iterator = string[Symbol.iterator]();
    expect(iterator.next().value).toBe("😃");
    expect(getStringExternalMemorySize(string)).toBe(0);
    expect(iterator.next().value).toBe("😃");
});
