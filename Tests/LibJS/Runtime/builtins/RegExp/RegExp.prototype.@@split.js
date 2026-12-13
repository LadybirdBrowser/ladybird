describe("basic functionality", () => {
    test("observes individual flag overrides", () => {
        const regexp = /^safe$/;
        const input = {
            toString() {
                Object.defineProperty(regexp, "ignoreCase", { value: true });
                return "SAFE";
            },
        };

        const result = RegExp.prototype[Symbol.split].call(regexp, input);
        expect(JSON.stringify(result)).toBe('["",""]');
    });

    test("sticky patterns split like non-sticky ones", () => {
        expect("abc".split(/b/y)).toEqual(["a", "c"]);
        expect("bab".split(/b/y)).toEqual(["", "a", ""]);
        expect("abab".split(/b/gy)).toEqual(["a", "a", ""]);
        expect("abc".split(/(b)/y)).toEqual(["a", "b", "c"]);
        expect("abc".split(/b/y, 1)).toEqual(["a"]);
    });

    test("observes an inherited species constructor", () => {
        const originalSpecies = Object.getOwnPropertyDescriptor(RegExp, Symbol.species);
        try {
            Object.defineProperty(RegExp, Symbol.species, {
                configurable: true,
                value: function Species() {
                    throw new Error("BLOCKED");
                },
            });

            expect(() => "SAFE".split(/x/)).toThrowWithMessage(Error, "BLOCKED");
        } finally {
            Object.defineProperty(RegExp, Symbol.species, originalSpecies);
        }
    });

    test("observes species on a replaced inherited constructor", () => {
        const originalConstructor = Object.getOwnPropertyDescriptor(RegExp.prototype, "constructor");
        try {
            const Constructor = function () {};
            Object.defineProperty(Constructor, Symbol.species, {
                get() {
                    throw new Error("BLOCKED");
                },
            });
            Object.defineProperty(RegExp.prototype, "constructor", {
                configurable: true,
                writable: true,
                value: Constructor,
            });

            expect(() => "SAFE".split(/x/)).toThrowWithMessage(Error, "BLOCKED");
        } finally {
            Object.defineProperty(RegExp.prototype, "constructor", originalConstructor);
        }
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

                expect(() => "a,b".split(/,/)).toThrowWithMessage(Error, "BLOCKED " + flag);
            } finally {
                Object.defineProperty(RegExp.prototype, flag, original);
            }
        }
    });
});

describe("repeated splits of a large string", () => {
    const input = "long enough to be a separate string,another value;".repeat(32) + "end";

    test("each split returns independent elements and restores the last match", () => {
        const first = input.split(/[,;]/);
        first[0] = "changed";
        first.length = 1;
        gc();
        /(other)/.exec("other");
        const second = input.split(/[,;]/);
        expect(RegExp.lastMatch).toBe(";");
        expect(RegExp.rightContext).toBe("end");
        expect(RegExp.$1).toBe("");
        expect(second).not.toBe(first);
        expect(second).toHaveLength(65);
        expect(second[0]).toBe("long enough to be a separate string");
        expect(second[64]).toBe("end");
    });

    test("the end of the string is not searched", () => {
        /other/.exec("other");
        expect(input.split(/$/)).toEqual([input]);
        expect(RegExp.lastMatch).toBe("other");
        expect("a,b".split(/,|$/)).toEqual(["a", "b"]);
        expect(RegExp.lastMatch).toBe(",");
        expect(RegExp.rightContext).toBe("b");
    });

    test("a zero-width match after a separator contributes no field", () => {
        expect("a,b".split(/,|(?=b)/)).toEqual(["a", "b"]);
        expect(RegExp.lastMatch).toBe("");
        expect(RegExp.rightContext).toBe("b");
        expect("a😀b".split(/(?:)/u)).toEqual(["a", "😀", "b"]);
    });

    test("the separator, flags, captures, and limit matter", () => {
        expect(input.split(/a/)).toHaveLength(161);
        expect(input.split(/A/i)).toHaveLength(161);
        expect(input.split(/A/)).toEqual([input]);
        expect(input.split(/([,;])/)).toHaveLength(129);
        expect(input.split(/[,;]/, 2)).toEqual(["long enough to be a separate string", "another value"]);
    });

    test("ignored zero-width matches still affect legacy properties", () => {
        const text = "a".repeat(1024);
        text.split(/(?:)/);
        /other/.exec("other");
        const result = text.split(/(?:)/);
        expect(RegExp.lastMatch).toBe("");
        expect(RegExp.rightContext).toBe("a");
        expect(result).toHaveLength(1024);
    });
});
