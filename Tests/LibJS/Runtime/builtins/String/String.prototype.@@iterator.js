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

test("destructuring consumes code points before the rest of the string", () => {
    const [first, , third, ...rest] = "😃a\udfff雪🙂";
    expect(first).toBe("😃");
    expect(third).toBe("\udfff");
    expect(rest).toEqual(["雪", "🙂"]);
    const [, , missing = "gone"] = "😃a";
    expect(missing).toBe("gone");
});

test("IteratorClose observes a return method added during string iteration", () => {
    const prototype = Object.getPrototypeOf(""[Symbol.iterator]());
    let saved;
    try {
        for (const value of "😃ab") {
            expect(value).toBe("😃");
            prototype.return = function () {
                saved = this;
                return {};
            };
            break;
        }
    } finally {
        delete prototype.return;
    }
    expect(Object.getPrototypeOf(saved)).toBe(prototype);
    expect(saved.next().value).toBe("a");
    expect(saved.next().value).toBe("b");
    expect(saved.next().done).toBeTrue();
});

test("a return getter inherited during iteration receives the current iterator", () => {
    const prototype = Object.getPrototypeOf(""[Symbol.iterator]());
    const parent = Object.getPrototypeOf(prototype);
    let receiver;
    const customParent = {
        __proto__: parent,
        get return() {
            receiver = this;
            return undefined;
        },
    };
    try {
        for (const value of "😃雪b") {
            expect(value).toBe("😃");
            Object.setPrototypeOf(prototype, customParent);
            break;
        }
    } finally {
        Object.setPrototypeOf(prototype, parent);
    }
    expect(receiver.next().value).toBe("雪");
    expect(receiver.next().value).toBe("b");
    expect(receiver.next().done).toBeTrue();
});
