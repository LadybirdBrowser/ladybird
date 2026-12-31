test("invariants", () => {
    expect(String.prototype.replace).toHaveLength(2);
});

test("error cases", () => {
    [null, undefined].forEach(value => {
        expect(() => {
            value.replace("", "");
        }).toThrow(TypeError);
    });
});

test("basic string replacement", () => {
    expect("".replace("", "")).toBe("");
    expect("".replace("a", "")).toBe("");
    expect("".replace("", "a")).toBe("a");

    expect("a".replace("a", "")).toBe("");
    expect("a".replace("a", "b")).toBe("b");
    expect("aa".replace("a", "b")).toBe("ba");
    expect("ca".replace("a", "b")).toBe("cb");
});

test("convertible string replacement", () => {
    expect("123".replace(2, "x")).toBe("1x3");
    expect("123".replace("2", 4)).toBe("143");
    expect("123".replace(2, 4)).toBe("143");
});

test("functional string replacement", () => {
    expect(
        "a".replace("a", function () {
            return "b";
        })
    ).toBe("b");
    expect("a".replace("a", () => "b")).toBe("b");

    expect(
        "abc".replace("b", (search, position, string) => {
            expect(search).toBe("b");
            expect(position).toBe(1);
            expect(string).toBe("abc");
            return "x";
        })
    ).toBe("axc");
});

test("functional replacement preserves the source string backing storage", () => {
    const propertyHolder = { "prefix-match-suffix": true };
    const source = ["prefix", "match", "suffix"].join("-");

    expect(
        source.replace("match", (search, position, original) => {
            expect(search).toBe("match");
            expect(position).toBe(7);
            propertyHolder[original];
            return "replacement";
        })
    ).toBe("prefix-replacement-suffix");
});

test("basic regex replacement", () => {
    expect("".replace(/a/, "")).toBe("");
    expect("a".replace(/a/, "")).toBe("");

    expect("abc123def".replace(/\D/, "*")).toBe("*bc123def");
    expect("123abc456".replace(/\D/, "*")).toBe("123*bc456");
    expect("abc123def".replace(/\D/g, "*")).toBe("***123***");
    expect("123abc456".replace(/\D/g, "*")).toBe("123***456");
});

test("functional regex replacement", () => {
    expect(
        "a".replace(/a/, function () {
            return "b";
        })
    ).toBe("b");
    expect("a".replace(/a/, () => "b")).toBe("b");

    expect(
        "abc".replace(/\D/, (matched, position, string) => {
            expect(matched).toBe("a");
            expect(position).toBe(0);
            expect(string).toBe("abc");
            return "x";
        })
    ).toBe("xbc");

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

test("replacement with substitution", () => {
    expect("abc".replace("b", "$")).toBe("a$c");
    expect("abc".replace("b", "$.")).toBe("a$.c");

    expect("abc".replace("b", "$$")).toBe("a$c");
    expect("abc".replace("b", ">$$<")).toBe("a>$<c");
    expect("abc".replace("b", "$$$$")).toBe("a$$c");

    expect("abc".replace("b", "$&")).toBe("abc");
    expect("a123c".replace(/\d+/, "$&")).toBe("a123c");

    expect("abc".replace("b", "$`")).toBe("aac");
    expect("aabc".replace("b", "$`")).toBe("aaaac");
    expect("a123c".replace(/\d+/, "$`")).toBe("aac");

    expect("abc".replace("b", "$'")).toBe("acc");
    expect("abcc".replace("b", "$'")).toBe("acccc");
    expect("a123c".replace(/\d+/, "$'")).toBe("acc");

    expect("abc".replace("b", "$0")).toBe("a$0c");
    expect("abc".replace("b", "$99")).toBe("a$99c");
    expect("abc".replace("b", "$100")).toBe("a$100c");
    expect("abc".replace(/(a)b(c)/, "$0")).toBe("$0");
    expect("abc".replace(/(a)b(c)/, "$1")).toBe("a");
    expect("abc".replace(/(a)b(c)/, "$2")).toBe("c");
    expect("abc".replace(/(a)b(c)/, "$3")).toBe("$3");
    expect("abc".replace(/(a)b(c)/, "$2b$1")).toBe("cba");

    expect("abc".replace("b", "$<val>")).toBe("a$<val>c");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<")).toBe("$<");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<not_terminated")).toBe("$<not_terminated");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<not_found>")).toBe("");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<val1>")).toBe("a");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<val2>")).toBe("c");
    expect("abc".replace(/(?<val1>a)b(?<val2>c)/, "$<val2>b$<val1>")).toBe("cba");

    expect(/(?<𝒜>b)/u[Symbol.replace]("abc", "d$<𝒜>$`")).toBe("adbac");
    expect(/(?<$𐒤>b)/gu[Symbol.replace]("abc", "$'$<$𐒤>d")).toBe("acbdc");
});

test("replacement with substitution and 'groups' coerced to an object", () => {
    var r = /./;
    var coercibleValue = {
        length: 1,
        0: "b",
        index: 1,
        groups: "123",
    };

    r.exec = function () {
        return coercibleValue;
    };

    expect(r[Symbol.replace]("ab", "[$<length>]")).toBe("a[3]");
});

test("replacement value is evaluated before searching the source string", () => {
    var calls = 0;
    var replaceValue = {
        toString: function () {
            calls += 1;
            return "b";
        },
    };

    var newString = "".replace("a", replaceValue);
    expect(newString).toBe("");
    expect(calls).toBe(1);

    newString = "".replace(/a/g, replaceValue);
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

    var newString = "x".replace(searchValue, replaceValue);
    expect(newString).toBe("abc");
    expect(coerced).toBe("x");
});

test("override exec with function", () => {
    let calls = 0;

    let re = /test/;
    let oldExec = re.exec.bind(re);
    re.exec = function (...args) {
        ++calls;
        return oldExec(...args);
    };

    expect("test".replace(re, "x")).toBe("x");
    expect(calls).toBe(1);
});

test("override exec with bad function", () => {
    let calls = 0;

    let re = /test/;
    re.exec = function (...args) {
        ++calls;
        return 4;
    };

    expect(() => {
        "test".replace(re, "x");
    }).toThrow(TypeError);
    expect(calls).toBe(1);
});

test("override exec with non-function", () => {
    let re = /test/;
    re.exec = 3;
    expect("test".replace(re, "x")).toBe("x");
});

test("UTF-16", () => {
    expect("😀".replace("😀", "")).toBe("");
    expect("😀".replace("\ud83d", "")).toBe("\ude00");
    expect("😀".replace("\ude00", "")).toBe("\ud83d");

    expect("😀".replace(/\ud83d/, "")).toBe("\ude00");
    expect("😀".replace(/\ude00/, "")).toBe("\ud83d");
    expect("😀".replace(/\ud83d\ude00/, "")).toBe("");

    expect("😀".replace(/\ud83d/u, "")).toBe("😀");
    expect("😀".replace(/\ude00/u, "")).toBe("😀");
    expect("😀".replace(/\ud83d\ude00/u, "")).toBe("");

    expect("".replace("", "😀")).toBe("😀");
});

test("substitution with capture group", () => {
    expect("A".replace(/(A)/, "$1")).toBe("A");
    expect("A".replace(/(A)/, "$10")).toBe("A0");
    expect("A".replace(/(A)/, "$2")).toBe("$2");
});

test("Replace with unpaired surrogate", () => {
    expect("$".replace("$", "\ud83d")).toBe("\ud83d");
    expect("$ab".replace("$", "\ud83d")).toBe("\ud83dab");
    expect("\ud83d$ab".replace("\ud83d$", "ab")).toBe("abab");
});

test("check the result length before expanding a replacement template", () => {
    const input = "a".repeat(65536);
    expect(() => input.replace(input, "$&".repeat(16384))).toThrowWithMessage(
        RangeError,
        "string size must not overflow"
    );
});

test("repeated literal replacements still perform every conversion and callback", () => {
    const source = "0123456789".repeat(4) + "🔎";
    const needle = "012";
    const replacement = "new";
    let conversions = "";
    const object = {
        toString() {
            conversions += "s";
            return source;
        },
    };
    const search = {
        get [Symbol.replace]() {
            conversions += "m";
        },
        toString() {
            conversions += "n";
            return needle;
        },
    };
    const substitute = {
        toString() {
            conversions += "r";
            return replacement;
        },
    };
    for (let i = 0; i < 4; ++i) {
        expect(String.prototype.replace.call(object, search, substitute)).toBe("new" + source.slice(3));
        expect(source.replace(needle, replacement)).toBe("new" + source.slice(3));
        expect(source.replace(needle, "$&!")).toBe("012!" + source.slice(3));
        expect(source.replace(needle, () => String(i))).toBe(i + source.slice(3));
        expect(source.replace("🔎", needle)).toBe(source.slice(0, -2) + needle);
        if (i === 2) gc();
    }
    expect(conversions).toBe("msnr".repeat(4));
    const changed = collectGarbageOnEveryAllocation(() => source.replace(needle, "changed"));
    expect(changed).toBe("changed" + source.slice(3));
    expect(source.replace(needle, replacement)).toBe("new" + source.slice(3));
});

test("literal replacement chains survive eviction and collection", () => {
    const source = "0123456789".repeat(4);
    for (let i = 0; i < 1200; ++i) {
        const replacement = String(i);
        const first = source.replace("012", replacement);
        expect(first.replace("3456", "!")).toBe(replacement + "!" + source.slice(7));
        if (i === 600) gc();
    }
});

test("many group references without an end or without named captures", () => {
    const references = "$<".repeat(100_000);
    expect("abc".replace("b", references) === `a${references}c`).toBeTrue();
    expect("abc".replaceAll("b", references) === `a${references}c`).toBeTrue();
    expect("abc".replace(/b/, `${references}>$&`) === `a${references}>bc`).toBeTrue();
    expect("abc".replace(/(?<group>b)/, references) === `a${references}c`).toBeTrue();
    expect("abc".replace(/(?<group>b)/, `$<group>$<group>${references}$&$1`) === `abb${references}bbc`).toBeTrue();
});

test("reusing string substitution templates preserves conversions and the match context", () => {
    let calls = 0;
    const template = {
        toString() {
            ++calls;
            return "[$$-$&-$'-$`]";
        },
    };
    for (const prefix of ["a".repeat(64), "雪".repeat(65)]) {
        const input = prefix + "!abc";
        for (let i = 0; i < 4; ++i) {
            expect(input.replace("!", template)).toBe(prefix + "[$-!-abc-" + prefix + "]abc");
            expect(input.replace("a", "($&)")).toBe(prefix[0] === "a" ? "(a)" + input.slice(1) : prefix + "!(a)bc");
        }
        gc();
    }
    expect(calls).toBe(8);
});

test("a single replacement shares long unchanged ranges", () => {
    const source = "ab雪!".repeat(2048);
    const changed = source.replace("雪", "🙂");
    expect(changed.length).toBe(source.length + 1);
    expect(getStringExternalMemorySize(source)).toBe(0);
    expect(getStringExternalMemorySize(changed)).toBe(0);
    expect(changed).toBe("ab🙂!" + "ab雪!".repeat(2047));
});

test("replace in each half of a concatenation", () => {
    const left = "ab".repeat(1024);
    const right = "c雪".repeat(1024);
    const input = left + right;
    expect(input.replace("z", "?")).toBe(input);
    expect(input.replace("c", "[$&]")).toBe(left + "[c]雪" + "c雪".repeat(1023));
    expect(input.replace("b", "")).toBe("a" + "ab".repeat(1023) + right);
    expect(input.replace("bc", "*")).toBe(left.slice(0, -1) + "*" + right.slice(1));
    expect(input.replace("c", "$`")).toBe(left + left + right.slice(1));
    expect(input.replace("b", "$'")).toBe("a" + input.slice(2).repeat(2));
    expect(
        (left + right).replace("雪", (match, index, original) => {
            expect(match).toBe("雪");
            expect(index).toBe(2049);
            expect(original).toBe(input);
            gc();
            return "$&";
        })
    ).toBe(left + "c$&" + right.slice(2));
});

test("successive edits keep the prefix and unmodified suffix in order", () => {
    const suffix = "雪-".repeat(1024);
    let text = ",a,".repeat(80) + suffix;
    for (let i = 0; i < 80; ++i) {
        text = text.replace(",", "😃").replace(",", "!");
        if (i === 40) gc();
    }
    expect(text).toBe("😃a!".repeat(80) + suffix);
});

test("searches on either side of a nested concatenation", () => {
    const prefix = "A".repeat(1500) + "-";
    const suffix = "B".repeat(8192);
    const value = prefix + suffix;
    const edited = value.replace("-", "月!");
    expect(edited.indexOf("!")).toBe(1501);
    expect(edited.lastIndexOf("月")).toBe(1500);
    expect(getStringExternalMemorySize(edited)).toBe(0);
    expect(edited.replace("B", "雪")).toBe(prefix.slice(0, -1) + "月!雪" + suffix.slice(1));
    expect((suffix + prefix).replace("-", "山!").lastIndexOf("山")).toBe(8192 + 1500);
});
