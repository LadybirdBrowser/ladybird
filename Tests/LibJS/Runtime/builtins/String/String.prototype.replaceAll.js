test("invariants", () => {
    expect(String.prototype.replaceAll).toHaveLength(2);
});

test("error cases", () => {
    [null, undefined].forEach(value => {
        expect(() => {
            value.replace("", "");
        }).toThrow(TypeError);
    });

    expect(() => {
        "".replaceAll(/abc/, "");
    }).toThrow(TypeError);
});

test("basic string replacement", () => {
    expect("".replaceAll("", "")).toBe("");
    expect("".replaceAll("a", "")).toBe("");
    expect("".replaceAll("", "a")).toBe("a");
    expect("abc".replaceAll("", "x")).toBe("xaxbxcx");

    expect("a".replaceAll("a", "")).toBe("");
    expect("a".replaceAll("a", "b")).toBe("b");
    expect("aa".replaceAll("a", "b")).toBe("bb");
    expect("ca".replaceAll("a", "b")).toBe("cb");
    expect("aca".replaceAll("a", "b")).toBe("bcb");
    expect("aca".replaceAll("ca", "b")).toBe("ab");
    expect("aca".replaceAll("ac", "b")).toBe("ba");
});

test("convertible string replacement", () => {
    expect("1223".replaceAll(2, "x")).toBe("1xx3");
    expect("1223".replaceAll("2", 4)).toBe("1443");
    expect("1223".replaceAll(2, 4)).toBe("1443");
});

test("single code unit replacements across storage widths", () => {
    const input = "a,b,".repeat(65);
    expect(input.replaceAll(",", "$")).toBe("a$b$".repeat(65));
    expect(input.replaceAll(",", "\u0100")).toBe("a\u0100b\u0100".repeat(65));
    expect(input.replaceAll("\u012c", "x")).toBe(input);
    const wide = ("雪" + input + "雪").slice(1, -1);
    expect(wide.replaceAll(",", "\xff")).toBe("a\xffb\xff".repeat(65));
    expect("😀😀".replaceAll("\ude00", "x")).toBe("\ud83dx\ud83dx");
    expect("a\0b\0".replaceAll("\0", "\ud800")).toBe("a\ud800b\ud800");
});

test("non-overlapping replacements across block boundaries", () => {
    for (const separator of [",", "\u0100", "aa"]) {
        const fields = ["", "b".repeat(62), "", "c".repeat(64), "", "end", ""];
        const input = fields.join(separator);
        for (const replacement of ["", "longer", "雪!", "$$"]) {
            expect(input.replaceAll(separator, replacement)).toBe(
                fields.join(replacement === "$$" ? "$" : replacement)
            );
        }
        const positions = [];
        expect(
            input.replaceAll(separator, (match, index) => {
                positions.push(index);
                return ":";
            })
        ).toBe(fields.join(":"));
        let offset = 0;
        const expected = fields.slice(0, -1).map(field => {
            const position = offset + field.length;
            offset = position + separator.length;
            return position;
        });
        expect(positions).toEqual(expected);
    }
    expect("aaaaa".replaceAll("aa", "x")).toBe("xxa");
    expect("😀".replaceAll("", "-")).toBe("-\ud83d-\ude00-");
});

test("inserting at code unit boundaries in Latin-1 and UTF-16 strings", () => {
    for (const [pattern, separator, pair] of [
        ["éx", "!", "é!x!"],
        ["øx", "雪", "ø雪x雪"],
        ["😀", "é", "\ud83dé\ude00é"],
        ["ab", "\ud800", "a\ud800b\ud800"],
    ]) {
        expect(pattern.repeat(129).replaceAll("", separator)).toBe(separator + pair.repeat(129));
    }
});

test("substitution templates with and without surrounding text", () => {
    const input = "a,b,".repeat(65);
    expect(input.replaceAll(",", "[$&$$$1]")).toBe("a[,$$1]b[,$$1]".repeat(65));
    expect(input.replaceAll("", "-")).toBe("-" + "a-,-b-,-".repeat(65));
    expect("ababa".replaceAll("b", "<$`:$'>")).toBe("a<a:aba>a<aba:a>a");
    expect("abc".replaceAll("", "<$`>")).toBe("<>a<a>b<ab>c<abc>");
    expect("abc".replaceAll("", "$&")).toBe("abc");
    expect("abc".replaceAll("", (_, index) => index)).toBe("0a1b2c3");
});

test("expand a replacement template on substrings returned by conversions", () => {
    const receiver = { toString: () => "a雪".repeat(97).slice(1, -1) };
    const search = { toString: () => "a雪".repeat(33).slice(1, -1) };
    const match = "雪a".repeat(32);
    expect(String.prototype.replaceAll.call(receiver, search, "<$&>")).toBe(`<${match}>`.repeat(3));
});

test("functional string replacement", () => {
    expect(
        "aba".replaceAll("a", function () {
            return "c";
        })
    ).toBe("cbc");
    expect("aba".replaceAll("a", () => "c")).toBe("cbc");

    expect(
        "aba".replaceAll("a", (search, position, string) => {
            expect(search).toBe("a");
            expect(position <= 2).toBeTrue();
            expect(string).toBe("aba");
            return "x";
        })
    ).toBe("xbx");

    const order = [];
    const result = "aba".replaceAll("a", (_, position) => {
        order.push("call " + position);
        return {
            toString() {
                order.push("convert " + position);
                gc();
                return String(position);
            },
        };
    });
    expect(result).toBe("0b2");
    expect(order).toEqual(["call 0", "convert 0", "call 2", "convert 2"]);
});

test("basic regex replacement", () => {
    expect("".replaceAll(/a/g, "")).toBe("");
    expect("a".replaceAll(/a/g, "")).toBe("");

    expect("abc123def".replaceAll(/\D/g, "*")).toBe("***123***");
    expect("123abc456".replaceAll(/\D/g, "*")).toBe("123***456");

    expect("aaab a a aac".replaceAll("aa", "z")).toBe("zab a a zc");
    expect("aaab a a aac".replaceAll("aa", "a")).toBe("aab a a ac");
    expect("aaab a a aac".replaceAll("a", "a")).toBe("aaab a a aac");
    expect("aaab a a aac".replaceAll("a", "z")).toBe("zzzb z z zzc");
});

test("functional regex replacement", () => {
    expect(
        "a".replace(/a/g, function () {
            return "b";
        })
    ).toBe("b");
    expect("a".replace(/a/g, () => "b")).toBe("b");

    expect(
        "abc".replace(/\D/g, (matched, position, string) => {
            expect(matched).toBe(string[position]);
            expect(position <= 2).toBeTrue();
            expect(string).toBe("abc");
            return "x";
        })
    ).toBe("xxx");

    expect(
        "abc".replace(/(\D)/g, (matched, capture1, position, string) => {
            expect(matched).toBe(string[position]);
            expect(capture1).toBe(string[position]);
            expect(position <= 2).toBeTrue();
            expect(string).toBe("abc");
            return "x";
        })
    ).toBe("xxx");

    expect(
        "abcd".replace(/(\D)b(\D)/g, (matched, capture1, capture2, position, string) => {
            expect(matched).toBe("abc");
            expect(capture1).toBe("a");
            expect(capture2).toBe("c");
            expect(position).toBe(0);
            expect(string).toBe("abcd");
            return "x";
        })
    ).toBe("xd");
});

test("replacement value is evaluated before searching the source string", () => {
    var calls = 0;
    var replaceValue = {
        toString: function () {
            calls += 1;
            return "b";
        },
    };

    var newString = "".replaceAll("a", replaceValue);
    expect(newString).toBe("");
    expect(calls).toBe(1);

    newString = "".replaceAll(/a/g, replaceValue);
    expect(newString).toBe("");
    expect(calls).toBe(2);
});

test("search value is coerced to a string", () => {
    var calls = 0;
    var coerced;

    var searchValue = {
        toString: function () {
            calls += 1;
            return "x";
        },
    };

    var replaceValue = function (matched) {
        coerced = matched;
        return "abc";
    };

    var newString = "x".replaceAll(searchValue, replaceValue);
    expect(newString).toBe("abc");
    expect(coerced).toBe("x");
});

test("UTF-16", () => {
    expect("😀".replaceAll("😀", "")).toBe("");
    expect("😀".replaceAll("\ud83d", "")).toBe("\ude00");
    expect("😀".replaceAll("\ude00", "")).toBe("\ud83d");
    expect("😀😀😀".replaceAll("\ud83d", "")).toBe("\ude00\ude00\ude00");
    expect("😀😀😀".replaceAll("\ude00", "")).toBe("\ud83d\ud83d\ud83d");

    expect("😀".replaceAll(/\ud83d/g, "")).toBe("\ude00");
    expect("😀".replaceAll(/\ude00/g, "")).toBe("\ud83d");
    expect("😀".replaceAll(/\ud83d\ude00/g, "")).toBe("");
    expect("😀😀😀".replaceAll(/\ud83d/g, "")).toBe("\ude00\ude00\ude00");
    expect("😀😀😀".replaceAll(/\ude00/g, "")).toBe("\ud83d\ud83d\ud83d");
    expect("😀😀😀".replaceAll(/\ud83d\ude00/g, "")).toBe("");

    expect("😀".replaceAll(/\ud83d/gu, "")).toBe("😀");
    expect("😀".replaceAll(/\ude00/gu, "")).toBe("😀");
    expect("😀".replaceAll(/\ud83d\ude00/gu, "")).toBe("");
    expect("😀😀😀".replaceAll(/\ud83d/gu, "")).toBe("😀😀😀");
    expect("😀😀😀".replaceAll(/\ude00/gu, "")).toBe("😀😀😀");
    expect("😀😀😀".replaceAll(/\ude00/gu, "")).toBe("😀😀😀");
    expect("😀😀😀".replaceAll(/\ud83d\ude00/gu, "")).toBe("");
});

test("the combined expansion of multiple replacement templates must fit in a string", () => {
    const input = "a".repeat(65536);
    expect(() => input.replaceAll("a", "$'")).toThrowWithMessage(RangeError, "string size must not overflow");
    expect(input.replaceAll("a", "$&")).toBe(input);
});

test("insert several units at every boundary with an empty search string", () => {
    for (const input of ["a", "fooé", "A😀雪\udc00", "xé".repeat(64), "東京".repeat(65)]) {
        for (const separator of ["ab", "😀", "é日", "xyz", "😀!", "-long-", "\ud800\ud800"]) {
            let expected = separator;
            for (let i = 0; i < input.length; ++i) expected += input[i] + separator;
            expect(input.replaceAll("", separator)).toBe(expected);
        }
    }
    expect("xy".replaceAll("", "a$&b")).toBe("abxabyab");
});

test("remove individual code units without skipping adjacent matches", () => {
    for (const n of [0, 1, 7, 8, 15, 16, 31, 32, 63, 64, 65, 257]) {
        expect("é".repeat(n).replaceAll("é", "")).toBe("");
        expect(("x".repeat(n) + "é").replaceAll("é", "")).toBe("x".repeat(n));
        expect("élève".repeat(n).replaceAll("è", "")).toBe("élve".repeat(n));
        expect("A雪雪B".repeat(n).replaceAll("雪", "")).toBe("AB".repeat(n));
        expect("😀😀".repeat(n).replaceAll("\ud83d", "")).toBe("\ude00\ude00".repeat(n));
        expect("\ud800\0\udc00".repeat(n).replaceAll("\0", "")).toBe("𐀀".repeat(n));
    }
});
