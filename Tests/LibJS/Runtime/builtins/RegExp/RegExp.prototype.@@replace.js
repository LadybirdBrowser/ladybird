describe("many-match global replace", () => {
    test("batch replace with many matches produces correct output", () => {
        // Exercise the batch find_all path with enough matches to force buffer growth.
        let input = "a".repeat(1000);
        let result = input.replace(/a/g, "b");
        expect(result).toBe("b".repeat(1000));
    });

    test("batch replace agrees with non-batch replace", () => {
        let input = "xyzxyzxyz".repeat(200);
        // Global non-sticky: uses batch path.
        let batchResult = input.replace(/xyz/g, "AB");
        // Verify correctness.
        expect(batchResult).toBe("AB".repeat(600));
    });
});

describe("basic functionality", () => {
    test("uses flags property instead of individual property lookups", () => {
        let accessedFlags = false;
        let accessedGlobal = false;
        let accessedUnicode = false;

        class RegExp1 extends RegExp {
            get flags() {
                accessedFlags = true;
                return "g";
            }
            get global() {
                accessedGlobal = true;
                return false;
            }
            get unicode() {
                accessedUnicode = true;
                return false;
            }
        }

        RegExp.prototype[Symbol.replace].call(new RegExp1("foo"));
        expect(accessedFlags).toBeTrue();
        expect(accessedGlobal).toBeFalse();
        expect(accessedUnicode).toBeFalse();
    });

    test("uses own unicodeSets property", () => {
        const regexp = /(?:)/g;
        Object.defineProperty(regexp, "unicodeSets", { configurable: true, value: true });

        const output = "😀".replace(regexp, "X");

        expect(output).toBe("X😀X");
        expect(output.isWellFormed()).toBeTrue();
    });

    test("successful fast replace invalidates nonlegacy state", () => {
        function NewTarget() {}
        NewTarget.prototype = RegExp.prototype;
        const regexp = Reflect.construct(RegExp, ["(.)"], NewTarget);

        /(PROTECTED)/.test("PROTECTED");
        expect("x".replace(regexp, "y")).toBe("y");
        expect(RegExp.input).toBe("");
        expect(RegExp.$1).toBe("");
    });

    test("observes a replaced inherited flags getter", () => {
        const originalFlags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags");
        try {
            Object.defineProperty(RegExp.prototype, "flags", {
                configurable: true,
                get() {
                    throw new Error("BLOCKED");
                },
            });

            expect(() => "SAFE".replace(/x/, "y")).toThrowWithMessage(Error, "BLOCKED");
        } finally {
            Object.defineProperty(RegExp.prototype, "flags", originalFlags);
        }
    });

    test("observes an own flag property", () => {
        const regexp = /^SAFE$/;
        Object.defineProperty(regexp, "dotAll", {
            configurable: true,
            get() {
                throw new Error("BLOCKED");
            },
        });

        expect(() => "SAFE".replace(regexp, "y")).toThrowWithMessage(Error, "BLOCKED");
    });

    test("observes a non-writable lastIndex on a global pattern", () => {
        const pattern = /a/g;
        Object.defineProperty(pattern, "lastIndex", { writable: false });

        expect(() => "aaa".replace(pattern, "b")).toThrowWithMessage(
            TypeError,
            "Cannot set read-only property 'lastIndex' of [object RegExpObject]"
        );
    });

    test("observes a replaced inherited flag accessor", () => {
        const flags = [
            "flags",
            "hasIndices",
            "global",
            "ignoreCase",
            "multiline",
            "dotAll",
            "unicode",
            "unicodeSets",
            "sticky",
        ];

        for (const flag of flags) {
            const original = Object.getOwnPropertyDescriptor(RegExp.prototype, flag);
            try {
                Object.defineProperty(RegExp.prototype, flag, {
                    configurable: true,
                    get() {
                        throw new Error("BLOCKED " + flag);
                    },
                });

                expect(() => "x x".replace(/x/g, "y")).toThrowWithMessage(Error, "BLOCKED " + flag);
            } finally {
                Object.defineProperty(RegExp.prototype, flag, original);
            }
        }
    });

    test("revalidates global after replacement coercion", () => {
        const regexp = /x/g;
        const replacement = {
            toString() {
                Object.defineProperty(regexp, "global", {
                    configurable: true,
                    get() {
                        throw new Error("BLOCKED");
                    },
                });
                return "y";
            },
        };

        expect(() => "x x".replace(regexp, replacement)).toThrowWithMessage(Error, "BLOCKED");
    });

    test("revalidates exec after replacement coercion", () => {
        const regexp = /^SAFE$/;
        let execCalls = 0;
        const replacement = {
            toString() {
                regexp.exec = () => {
                    ++execCalls;
                    return Object.assign(["unsafe"], { index: 0 });
                };
                return "BLOCKED";
            },
        };

        expect("unsafe".replace(regexp, replacement)).toBe("BLOCKED");
        expect(execCalls).toBe(1);
    });

    test("coerces the replacement exactly once", () => {
        const counted = pattern => {
            let calls = 0;
            const replacement = {
                toString() {
                    ++calls;
                    return "$&!";
                },
            };
            "aa".replace(pattern, replacement);
            return calls;
        };

        expect(counted(/a/)).toBe(1);
        expect(counted(/a/g)).toBe(1);
    });
});

test("legacy static properties after a global replace without captures", () => {
    expect("a-b-c".replace(/-/g, "_")).toBe("a_b_c");
    expect(RegExp.lastMatch).toBe("-");
    expect(RegExp.leftContext).toBe("a-b");
    expect(RegExp.rightContext).toBe("c");
    expect(RegExp.lastParen).toBe("");
    expect(RegExp.$1).toBe("");

    expect("x1y22z".replace(/(\d+)/g, "#")).toBe("x#y#z");
    expect(RegExp.lastMatch).toBe("22");
    expect(RegExp.$1).toBe("22");
});

test("replacement values that are not strings", () => {
    const regexp = /-/g;
    expect("a-b".replace(regexp, 1)).toBe("a1b");
    expect("a-b".replace(regexp, null)).toBe("anullb");
    expect(regexp.lastIndex).toBe(0);
    expect(() => "a-b".replace(regexp, Symbol())).toThrow(TypeError);
});

describe("replacing with functions and substitutions", () => {
    test("the replacer sees the state after all matches were found", () => {
        const regexp = /(a)|(b)/g;
        const calls = [];
        const result = "abcab".replace(regexp, (match, a, b, position, string) => {
            calls.push([match, a, b, position, string, regexp.lastIndex, RegExp.lastMatch]);
            regexp.lastIndex = 3;
            return `<${match}>`;
        });
        expect(result).toBe("<a><b>c<a><b>");
        expect(regexp.lastIndex).toBe(3);
        expect(calls).toEqual([
            ["a", "a", undefined, 0, "abcab", 0, "b"],
            ["b", undefined, "b", 1, "abcab", 3, "b"],
            ["a", "a", undefined, 3, "abcab", 3, "b"],
            ["b", undefined, "b", 4, "abcab", 3, "b"],
        ]);
    });

    test("empty matches, surrogate pairs and other flags", () => {
        expect("aaa".replace(/a*?/g, (match, position) => `[${position}]`)).toBe("[0]a[1]a[2]a[3]");
        expect("😀x😀".replace(/(?:)/gu, "-")).toBe("-😀-x-😀-");
        expect("😀x".replace(/(?:)/g, "-")).toBe("-\uD83D-\uDE00-x-");
        expect("abc".replace(/(?<n>b)/, (...args) => typeof args[args.length - 1])).toBe("aobjectc");
        expect("abcabc".replace(/b/y, "X")).toBe("abcabc");
        expect("aXbX".replace(/x/gi, match => match.toLowerCase())).toBe("axbx");
        expect("abc".replace(/z/g, () => "never")).toBe("abc");

        const nonGlobal = /o/;
        nonGlobal.lastIndex = 5;
        expect("foo".replace(nonGlobal, () => String(nonGlobal.lastIndex))).toBe("f5o");
        expect(nonGlobal.lastIndex).toBe(5);
    });

    test("captures in the arguments of a replacer and in substitutions", () => {
        const native = /(\d)(x)?(y)?/g;
        const generic = /(\d)(x)?(y)?/g;
        const exec = generic.exec;
        generic.exec = function (string) {
            return exec.call(this, string);
        };
        for (const regexp of [native, generic]) {
            const calls = [];
            const result = "a1xb2y".replace(regexp, (...args) => {
                calls.push(args);
                return { toString: () => `<${args[0]}>` };
            });
            expect(result).toBe("a<1x>b<2y>");
            expect(calls).toEqual([
                ["1x", "1", "x", undefined, 1, "a1xb2y"],
                ["2y", "2", undefined, "y", 4, "a1xb2y"],
            ]);
            expect("a1xb2y".replace(regexp, "[$1|$2|$3|$&]")).toBe("a[1|x||1x]b[2||y|2y]");
            expect("a1xb2y".replace(regexp, (match, digit) => "-".repeat(3) + digit)).toBe("a---1b---2");
        }
    });

    test("a replacer that throws leaves lastIndex and the legacy static properties to the matches", () => {
        const regexp = /(\d)/g;
        let calls = 0;
        expect(() =>
            "a1b2c3".replace(regexp, () => {
                if (++calls === 2) throw new Error("stop");
                return "x";
            })
        ).toThrow(Error);
        expect(calls).toBe(2);
        expect(regexp.lastIndex).toBe(0);
        expect(RegExp.lastMatch).toBe("3");
        expect(RegExp.$1).toBe("3");
    });

    test("substitutions", () => {
        expect("a1b22".replace(/(\d)(x)?/g, "[$1|$2|$&|$`|$']")).toBe("a[1||1|a|b22]b[2||2|a1b|2][2||2|a1b2|]");
        expect("hello".replace(/l/g, "$$")).toBe("he$$o");
        expect("hello".replace(/(l)/g, "$11")).toBe("hel1l1o");
        expect("hello".replace(/(l)/, "$0")).toBe("he$0lo");
    });
});

test("flag getters changed after replacing", () => {
    expect("a-b".replace(/-/g, "+")).toBe("a+b");
    const descriptor = Object.getOwnPropertyDescriptor(RegExp.prototype, "global");
    const originalGetter = descriptor.get;
    let calls = 0;
    Object.defineProperty(RegExp.prototype, "global", {
        get() {
            ++calls;
            return originalGetter.call(this);
        },
        configurable: true,
    });
    try {
        expect("a-b-c".replace(/-/g, "+")).toBe("a+b+c");
        expect(calls).toBe(1);
    } finally {
        Object.defineProperty(RegExp.prototype, "global", descriptor);
    }
    expect("a-b-c".replace(/-/g, "+")).toBe("a+b+c");
    expect(calls).toBe(1);
});

test("replacement patterns of matches found natively", () => {
    expect("hello world".replace(/(o)/g, "[$1]")).toBe("hell[o] w[o]rld");
    expect("abc".replace(/(x)?b/, "<$1>")).toBe("a<>c");
    expect("abc".replace(/b/, "$&$&")).toBe("abbc");
    expect("abc".replace(/b/, "[$`|$']")).toBe("a[a|c]c");
    expect("abc".replace(/b/, "$$")).toBe("a$c");
    expect("abc".replace(/(b)/, "$10")).toBe("ab0c");
    expect("abc".replace(/(b)/, "$01")).toBe("abc");
    expect("abc".replace(/(b)/, "$2")).toBe("a$2c");
    expect("abc".replace(/(b)/, "$<name>")).toBe("a$<name>c");
    expect("abc".replace(/(?<name>b)/, "[$<name>]")).toBe("a[b]c");
    expect("aaa".replace(/a/g, "$'")).toBe("aaa".replace(/a/g, (match, offset, string) => string.slice(offset + 1)));
    expect("ébé".replace(/(b)/g, "<$1$1>")).toBe("é<bb>é");
    expect("x".repeat(40).replace(/(x)(x)/g, "$2")).toBe("x".repeat(20));
    expect("a1b2".replace(/(\d)/g, "{$1}")).toBe("a{1}b{2}");
});

test("no-op replacements preserve semantics and legacy properties", () => {
    const re = /\s+/g;
    re.lastIndex = 3;
    expect("a b c".replace(re, " ")).toBe("a b c");
    expect(re.lastIndex).toBe(0);
    expect(RegExp.lastMatch).toBe(" ");

    expect("a b  c\td".replace(/[ \t\r\n\f]+/g, " ")).toBe("a b c d");
    expect("a b c".replace(/[ \t\r\n\f]+/g, " ")).toBe("a b c");
    expect("abc".replace(/\s+/g, " ")).toBe("abc");
    expect("foo bar foo".replace(/foo/g, "foo")).toBe("foo bar foo");
    expect(RegExp.lastMatch).toBe("foo");
    expect("foo bar baz".replace(/foo/, "foo")).toBe("foo bar baz");
});

test("global replace finds a match after a start position that runs out of backtracking steps", () => {
    const string = "x" + "a".repeat(32) + "!z";
    expect(string.replace(/x(?:(a|aa)+)+b|z/g, "Z")).toBe("x" + "a".repeat(32) + "!Z");
});

test("global regexp without captures and a replacement that is not plain text", () => {
    const indices = [];
    const upper = (match, index, string) => {
        expect(string).toBe("a1b2é3");
        indices.push(index);
        return `<${match}>`;
    };
    expect("a1b2é3".replace(/[0-9]/g, upper)).toBe("a<1>b<2>é<3>");
    expect(indices).toEqual([1, 3, 5]);
    expect(RegExp.lastMatch).toBe("3");

    expect("a1b2".replace(/[0-9]/g, "[$&|$`]")).toBe("a[1|a]b[2|a1b]");
    expect("ab".replace(/(?:)/g, (match, index) => index)).toBe("0a1b2");
    expect("\u{1f600}".replace(/(?:)/g, () => "-")).toBe("-\ud83d-\ude00-");
    expect("\u{1f600}".replace(/(?:)/gu, () => "-")).toBe("-\u{1f600}-");

    const regexp = /x/g;
    regexp.lastIndex = 2;
    expect("xaxbx".replace(regexp, () => "y")).toBe("yayby");
    expect(regexp.lastIndex).toBe(0);
});

test("replacement function that uses the same regexp", () => {
    const regexp = /[a-c]/g;
    const result = "a-b-c".replace(regexp, match => "xaxbxcx".replace(regexp, () => match));
    expect(result).toBe("xaxaxax-xbxbxbx-xcxcxcx");
});

test("matches of a character class at every place of the input", () => {
    for (const suffix of ["", "\u1234"]) {
        for (let length = 1; length < 40; ++length) {
            for (let start = 0; start < length; ++start) {
                const before = "x".repeat(start);
                const after = "x".repeat(length - start - 1) + suffix;
                const mark = (match, position) => `<${position}:${match}>`;
                expect((before + ":" + after).replace(/[=:]/g, mark)).toBe(`${before}<${start}::>${after}`);
                expect((before + "AB" + after).replace(/[A-Z]+/g, mark)).toBe(`${before}<${start}:AB>${after}`);
                expect((before + after).replace(/[=:]/g, mark)).toBe(before + after);
            }
        }
    }
});
