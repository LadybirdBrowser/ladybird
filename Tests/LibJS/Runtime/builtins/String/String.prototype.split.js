test("basic functionality", () => {
    expect(String.prototype.split).toHaveLength(2);

    expect("hello friends".split()).toEqual(["hello friends"]);
    expect("hello friends".split("")).toEqual(["h", "e", "l", "l", "o", " ", "f", "r", "i", "e", "n", "d", "s"]);
    expect("hello friends".split(" ")).toEqual(["hello", "friends"]);

    expect("a,b,c,d".split(",")).toEqual(["a", "b", "c", "d"]);
    expect(",a,b,c,d".split(",")).toEqual(["", "a", "b", "c", "d"]);
    expect("a,b,c,d,".split(",")).toEqual(["a", "b", "c", "d", ""]);
    expect("a,b,,c,d".split(",")).toEqual(["a", "b", "", "c", "d"]);
    expect(",a,b,,c,d,".split(",")).toEqual(["", "a", "b", "", "c", "d", ""]);
    expect(",a,b,,,c,d,".split(",,")).toEqual([",a,b", ",c,d,"]);
});

test("limits", () => {
    expect("a b c d".split(" ", 0)).toEqual([]);
    expect("a b c d".split(" ", 1)).toEqual(["a"]);
    expect("a b c d".split(" ", 3)).toEqual(["a", "b", "c"]);
    expect("a b c d".split(" ", 100)).toEqual(["a", "b", "c", "d"]);
});

test("regex split", () => {
    class RegExp1 extends RegExp {
        [Symbol.split](str, limit) {
            const result = RegExp.prototype[Symbol.split].call(this, str, limit);
            return result.map(x => `(${x})`);
        }
    }

    expect("2016-01-02".split(new RegExp1("-"))).toEqual(["(2016)", "(01)", "(02)"]);
    expect("2016-01-02".split(new RegExp("-"))).toEqual(["2016", "01", "02"]);

    expect(/a*?/[Symbol.split]("ab")).toEqual(["a", "b"]);
    expect(/a*/[Symbol.split]("ab")).toEqual(["", "b"]);

    let captureResult = /<(\/)?([^<>]+)>/[Symbol.split]("A<B>bold</B>and<CODE>coded</CODE>");
    expect(captureResult).toEqual([
        "A",
        undefined,
        "B",
        "bold",
        "/",
        "B",
        "and",
        undefined,
        "CODE",
        "coded",
        "/",
        "CODE",
        "",
    ]);

    expect(/(\ud83d\ude00)(\ud83d)(\ude00)/[Symbol.split]("x😀😀y")).toEqual(["x", "😀", "\ud83d", "\ude00", "y"]);
});

test("UTF-16", () => {
    var s = "😀";
    expect(s.split()).toEqual(["😀"]);
    expect(s.split("😀")).toEqual(["", ""]);
    expect(s.split("\ud83d")).toEqual(["", "\ude00"]);
    expect(s.split("\ude00")).toEqual(["\ud83d", ""]);

    expect(s.split(/\ud83d/)).toEqual(["", "\ude00"]);
    expect(s.split(/\ude00/)).toEqual(["\ud83d", ""]);

    s = "😀😀😀";
    expect(s.split(/\ud83d/)).toEqual(["", "\ude00", "\ude00", "\ude00"]);
    expect(s.split(/\ude00/)).toEqual(["\ud83d", "\ud83d", "\ud83d", ""]);
});

test("regex split observes inherited flags", () => {
    const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags");
    let calls = 0;
    let thrown;

    try {
        Object.defineProperty(RegExp.prototype, "flags", {
            configurable: true,
            get() {
                ++calls;
                throw "BLOCKED";
            },
        });
        "SAFE".split(/x/);
    } catch (error) {
        thrown = error;
    } finally {
        Object.defineProperty(RegExp.prototype, "flags", flags);
    }

    expect(thrown).toBe("BLOCKED");
    expect(calls).toBe(1);
});

test("regex split observes inherited @@match", () => {
    const match = Object.getOwnPropertyDescriptor(RegExp.prototype, Symbol.match);
    let calls = 0;
    let thrown;

    try {
        Object.defineProperty(RegExp.prototype, Symbol.match, {
            configurable: true,
            get() {
                ++calls;
                throw "BLOCKED";
            },
        });
        RegExp.prototype[Symbol.split].call(/x/, "SAFE");
    } catch (error) {
        thrown = error;
    } finally {
        Object.defineProperty(RegExp.prototype, Symbol.match, match);
    }

    expect(thrown).toBe("BLOCKED");
    expect(calls).toBe(1);
});

test("many substrings", () => {
    const words = Array.from({ length: 40 }, (_, i) => `word${i}`);
    const parts = words.join(", ").split(", ");
    gc();
    expect(parts).toEqual(words);
    expect(words.join("").split("").length).toBe(words.join("").length);
    expect(words.join(",").split(",", 20)).toEqual(words.slice(0, 20));

    for (let count = 1; count <= words.length; ++count) {
        const firstWords = words.slice(0, count);
        expect(firstWords.join(",").split(",")).toEqual(firstWords);
        expect(firstWords.join(",").split(/,/)).toEqual(firstWords);
        expect(firstWords.join(",").match(/\w+/g)).toEqual(firstWords);
    }
});

test("a single separator at block boundaries respects the limit and empty fields", () => {
    for (const separator of [",", "\xff", "\u0100", "\ud800"]) {
        const fields = ["", "a".repeat(30), "", "b".repeat(29), "", "", "c".repeat(65), ""];
        const input = fields.join(separator);
        for (let limit = 0; limit <= fields.length + 1; ++limit)
            expect(input.split(separator, limit)).toEqual(fields.slice(0, limit));
    }
});

test("splitting into code units preserves lone surrogates and stops inside a pair", () => {
    const units = ["\0", "\x7f", "\x80", "\xff", "雪", "\ud800", "x", "\ud83d", "\ude00"];
    const input = units.join("").repeat(32);
    expect(input.split("", units.length - 1)).toEqual(units.slice(0, -1));
    const parts = input.split("");
    gc();
    expect(parts).toHaveLength(input.length);
    expect(parts.join("")).toBe(input);
});

test("partial matches and overlaps in multi-code-unit separators", () => {
    for (const unit of ["a", "ñ", "雪", "\ud800"]) {
        for (const length of [2, 3, 8, 16, 17]) {
            const separator = unit.repeat(length - 1) + "b";
            const fields = ["", unit.repeat(130), "", "!", unit.repeat(65), ""];
            const input = fields.join(separator);
            expect(input.split(separator)).toEqual(fields);
            expect(input.split(separator, 3)).toEqual(fields.slice(0, 3));
            expect(input.replaceAll(separator, "!")).toBe(fields.join("!"));
        }
        expect(unit.repeat(129).split(unit.repeat(2))).toEqual([...Array(64).fill(""), unit]);
        expect(unit.repeat(129).replaceAll(unit.repeat(2), "$$")).toBe("$".repeat(64) + unit);
    }
});
