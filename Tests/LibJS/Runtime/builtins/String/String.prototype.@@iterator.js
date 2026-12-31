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

test("collect string code points into new arrays", () => {
    for (const [source, expected] of [
        ["", []],
        ["aéÿ", ["a", "é", "ÿ"]],
        ["a\ud83d\ud83d\ude03\udc00雪", ["a", "\ud83d", "😃", "\udc00", "雪"]],
        ["😃🚀", ["😃", "🚀"]],
    ]) {
        expect(Array.from(source)).toEqual(expected);
        expect([...source]).toEqual(expected);
        expect([0, ...source, 1]).toEqual([0, ...expected, 1]);
        const [, ...rest] = source;
        expect(rest).toEqual(expected.slice(1));
    }
    const source = "😃a雪".repeat(256);
    const values = Array.from(source);
    gc();
    expect(values).toHaveLength(768);
    expect(values.join("")).toBe(source);
    expect([...source].join("")).toBe(source);
    expect(Array.from("😃a", (value, index) => value + index)).toEqual(["😃0", "a1"]);
});

test("collecting strings observes changes to the iterator and its next method", () => {
    const iterator = String.prototype[Symbol.iterator];
    const prototype = Object.getPrototypeOf(""[Symbol.iterator]());
    const next = prototype.next;
    try {
        expect([..."x"]).toEqual(["x"]);
        prototype.next = function () {
            return { done: true };
        };
        expect(Array.from("abc")).toEqual([]);
        expect([..."abc"]).toEqual([]);
        prototype.next = next;
        String.prototype[Symbol.iterator] = function () {
            return ["custom"][Symbol.iterator]();
        };
        expect(Array.from("abc")).toEqual(["custom"]);
        expect([..."abc"]).toEqual(["custom"]);
    } finally {
        prototype.next = next;
        String.prototype[Symbol.iterator] = iterator;
    }
});

test("collect every Latin-1 character in fresh arrays", () => {
    const allBytes = String.fromCharCode(...Array.from({ length: 256 }, (_, i) => i));
    const input = allBytes.repeat(8);
    const units = input.split("");
    const points = Array.from(input);
    const [first, ...rest] = input;
    const spread = [...input];
    gc();
    expect(first).toBe("\x00");
    expect(rest.join("")).toBe(input.slice(1));
    expect(spread.join("")).toBe(input);
    expect(points.join("")).toBe(input);
    expect(units.join("")).toBe(input);
});

test("spread a string after existing elements", () => {
    const input = "aé月😃\udc00".repeat(256);
    const values = [42, ...input, "tail", ..."é\ud800", ...""];
    gc();
    expect(values.length).toBe(1284);
    expect(values[0]).toBe(42);
    expect(values.slice(1, -3).join("")).toBe(input);
    expect(values.slice(-3)).toEqual(["tail", "é", "\ud800"]);

    const withHole = [0, , ..."😃abc"];
    expect(1 in withHole).toBeFalse();
    expect(withHole.slice(2)).toEqual(["😃", "a", "b", "c"]);
    const onlyHoles = [, , ..."ñ"];
    expect(0 in onlyHoles).toBeFalse();
    expect(1 in onlyHoles).toBeFalse();
    expect(onlyHoles[2]).toBe("ñ");
});
