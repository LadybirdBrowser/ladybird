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

        RegExp.prototype[Symbol.match].call(new RegExp1("foo"));
        expect(accessedFlags).toBeTrue();
        expect(accessedGlobal).toBeFalse();
        expect(accessedUnicode).toBeFalse();
    });
});

describe("seek pattern with global flags", () => {
    test("doesn't consider matches from before the current position", () => {
        expect("1234\nabcdefg\n1234".match(/.*b(cd)/g)).toEqual(["abcd"]);
    });
});

describe("global match on an unmodified RegExp", () => {
    test("returns every match and resets lastIndex", () => {
        const regexp = /a(b)?/g;
        regexp.lastIndex = 5;
        expect("xab a ab".match(regexp)).toEqual(["ab", "a", "ab"]);
        expect(regexp.lastIndex).toBe(0);
    });

    test("leaves the legacy static properties at the last match", () => {
        "xab a ab".match(/a(b)?/g);
        expect(RegExp.lastMatch).toBe("ab");
        expect(RegExp.$1).toBe("b");
        expect(RegExp.leftContext).toBe("xab a ");
        expect(RegExp.rightContext).toBe("");
    });

    test("advances past empty matches", () => {
        expect("aaa".match(/(?:)/g)).toEqual(["", "", "", ""]);
    });

    test("returns null without a match", () => {
        expect("abc".match(/x/g)).toBeNull();
        expect("".match(/x/g)).toBeNull();
    });

    test("calls an own exec", () => {
        const regexp = /a/g;
        regexp.exec = () => null;
        expect("aaa".match(regexp)).toBeNull();
    });

    test("finds a match after a start position that runs out of backtracking steps", () => {
        expect(("x" + "a".repeat(32) + "!z").match(/x(?:(a|aa)+)+b|z/g)).toEqual(["z"]);
    });
});

describe("non-global match on an unmodified RegExp", () => {
    test("a sticky Unicode match returns captures and indices and converts lastIndex once", () => {
        const regexp = /(.)/duy;
        let reads = 0;
        regexp.lastIndex = {
            valueOf() {
                ++reads;
                return 1;
            },
        };
        const result = "x😀".match(regexp);
        expect(reads).toBe(1);
        expect(result[1]).toBe("😀");
        expect(result.index).toBe(1);
        expect(result.indices[1]).toEqual([1, 3]);
        expect(regexp.lastIndex).toBe(3);
        expect("x😀".match(regexp)).toBeNull();
        expect(regexp.lastIndex).toBe(0);
    });

    test("coercing the argument can override exec before matching", () => {
        const regexp = /a/;
        const argument = {
            toString() {
                regexp.exec = () => null;
                return "a";
            },
        };
        expect(regexp[Symbol.match](argument)).toBeNull();
    });
});
