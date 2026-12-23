test("basic functionality", () => {
    expect(RegExp.prototype.test).toHaveLength(1);
});

test("simple test", () => {
    let re = /test/;
    expect(re.test("test")).toBe(true);
    expect(re.test("test")).toBe(true);
});

test("non-global fast path coerces lastIndex", () => {
    const accepted = regexp => {
        regexp.lastIndex = Symbol("revoked");
        try {
            return regexp.test("allow");
        } catch {
            return false;
        }
    };

    expect(accepted(/^allow$/)).toBeFalse();
    expect(accepted(/^allow$/g)).toBeFalse();
});

test("simple global test", () => {
    let re = /test/g;
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(false);
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(true);
});

test("global test with offset lastIndex", () => {
    let re = /test/g;
    re.lastIndex = 2;
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(false);
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(true);
    expect(re.test("testtest")).toBe(false);
});

test("sticky test with offset lastIndex", () => {
    let re = /test/y;
    re.lastIndex = 2;
    expect(re.test("aatest")).toBe(true);
    expect(re.test("aatest")).toBe(false);
    expect(re.test("aatest")).toBe(false);
});

test("flag and options", () => {
    expect(/foo/gi.flags).toBe("gi");
    expect(/foo/mu.flags).toBe("mu");
    expect(/foo/gimsuy.flags).toBe("gimsuy");

    let re = /foo/gim;
    expect(re.dotAll).toBe(false);
    expect(re.global).toBe(true);
    expect(re.ignoreCase).toBe(true);
    expect(re.multiline).toBe(true);
    expect(re.sticky).toBe(false);
    expect(re.unicode).toBe(false);

    expect(() => {
        Function("/foo/gg");
    }).toThrowWithMessage(SyntaxError, "Repeated RegExp flag 'g'");

    expect(() => {
        Function("/foo/x");
    }).toThrowWithMessage(SyntaxError, "Invalid RegExp flag 'x'");
});

test("override exec with function", () => {
    let calls = 0;

    let re = /test/;
    let oldExec = re.exec.bind(re);
    re.exec = function (...args) {
        ++calls;
        return oldExec(...args);
    };

    expect(re.test("test")).toBe(true);
    expect(calls).toBe(1);
});

test("override exec on prototype", () => {
    let calls = 0;
    let original = RegExp.prototype.exec;
    try {
        RegExp.prototype.exec = function (s) {
            ++calls;
            return original.call(this, s);
        };

        let re = /abc.+de/;
        expect(re.test("abcXdef")).toBe(true);
        expect(calls).toBe(1);

        expect(re.test("no match")).toBe(false);
        expect(calls).toBe(2);
    } finally {
        RegExp.prototype.exec = original;
    }
});

test("override exec with bad function", () => {
    let calls = 0;

    let re = /test/;
    re.exec = function (...args) {
        ++calls;
        return 4;
    };

    expect(() => {
        re.test("test");
    }).toThrow(TypeError);
    expect(calls).toBe(1);
});

test("override exec with non-function", () => {
    let re = /test/;
    re.exec = 3;
    expect(re.test("test")).toBe(true);
});

test("successful fast test invalidates nonlegacy state", () => {
    function NewTarget() {}
    NewTarget.prototype = RegExp.prototype;
    const regexp = Reflect.construct(RegExp, ["(.)"], NewTarget);

    /(PROTECTED)/.test("PROTECTED");
    expect(regexp.test("P")).toBeTrue();
    expect(RegExp.input).toBe("");
    expect(RegExp.$1).toBe("");
});

test("property escapes", () => {
    expect(/\p{ASCII}/.test("a")).toBeFalse();
    expect(/\p{ASCII}/.test("p{ASCII}")).toBeTrue();
    expect(/\p{ASCII}/u.test("a")).toBeTrue();
    expect(/\p{ASCII}/u.test("😀")).toBeFalse();
    expect(/\p{ASCII_Hex_Digit}/u.test("1")).toBeTrue();
    expect(/\p{ASCII_Hex_Digit}/u.test("a")).toBeTrue();
    expect(/\p{ASCII_Hex_Digit}/u.test("x")).toBeFalse();
    expect(/\p{Any}/u.test("\u0378")).toBeTrue();
    expect(/\p{Assigned}/u.test("\u0378")).toBeFalse();
});

test("case-insensitive character class with mixed builtins and literals", () => {
    expect(/[\dA]/i.test("a")).toBeTrue();
    expect(/[\dA]/i.test("A")).toBeTrue();
    expect(/[\dA]/i.test("5")).toBeTrue();
    expect(/[\dA]/i.test("b")).toBeFalse();
});

test("a non-writable lastIndex is fine on a pattern that is neither global nor sticky", () => {
    // RegExpBuiltinExec writes lastIndex back only for a global or sticky pattern, so nothing here throws.
    const pattern = /a/;
    Object.defineProperty(pattern, "lastIndex", { writable: false });

    expect(pattern.test("aaa")).toBeTrue();
    expect(pattern.lastIndex).toBe(0);
});

test("character class with many overlapping ranges", () => {
    // More than eight ranges, where one range contains all the others.
    expect(/[\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]/.test("P")).toBeTrue();
    expect(/^[\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]+$/.test("PQR")).toBeTrue();
    expect(/[\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]/.test("{")).toBeFalse();
    expect(/[^\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]/.test("P")).toBeFalse();
    expect(/[\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]/v.test("P")).toBeTrue();
    expect(/^[\x00-\x7a\x10\x20\x30\x40\x60\x61\x62\x63]+$/v.test("PQR")).toBeTrue();
});

test("a failed test leaves the legacy static properties alone", () => {
    expect(/(a)/.exec("xa")).not.toBeNull();
    expect(/b/.test("c")).toBeFalse();
    expect(RegExp.$1).toBe("a");
    expect(RegExp.lastMatch).toBe("a");
    expect(RegExp.leftContext).toBe("x");
});

test("repeated test calls preserve captures, lastIndex and observable conversions", () => {
    function matches(pattern, value) {
        return pattern.test(value);
    }

    const pattern = /(a)/;
    for (let i = 0; i < 500; ++i) matches(pattern, "a");
    expect(matches(/(b)/, "abc")).toBeTrue();
    expect(matches(pattern, "xyz")).toBeFalse();
    expect(RegExp.$1).toBe("b");
    for (const re of [/a/g, /a/y]) {
        expect(matches(re, "a")).toBeTrue();
        expect(re.lastIndex).toBe(1);
        expect(matches(re, "a")).toBeFalse();
        expect(re.lastIndex).toBe(0);
    }

    const calls = [];
    pattern.lastIndex = {
        valueOf() {
            calls.push("index");
            return 0;
        },
    };
    expect(matches(pattern, "a")).toBeTrue();
    pattern.exec = value => {
        calls.push(value);
        return null;
    };
    expect(matches(pattern, "abc")).toBeFalse();
    expect(matches(pattern, { toString: () => "xyz" })).toBeFalse();
    expect(calls).toEqual(["index", "abc", "xyz"]);
});

test("character class searches honor start offsets, high bytes and partial final blocks", () => {
    for (const length of [15, 16, 17, 31, 32, 33, 48, 63]) {
        const filler = "x".repeat(length);
        expect(/[A-W0-9\x7f]/.test(filler)).toBeFalse();
        for (let i = 0; i < length; ++i) {
            const prefix = filler.slice(0, i);
            const suffix = filler.slice(i + 1);
            const pattern = /[A-W0-9\x7f]/g;
            pattern.lastIndex = 3;
            expect(pattern.exec("Axx" + prefix + "\x7f" + suffix).index).toBe(3 + i);
            expect(pattern.lastIndex).toBe(4 + i);
            expect(/[^a-z]/.exec(prefix + "é" + suffix).index).toBe(i);
            expect(/[A-W0-9]/.test(prefix + "Á" + suffix)).toBeFalse();
            expect(/[éA-W]/.exec(prefix + "é" + suffix).index).toBe(i);
        }
    }
});

test("a non-ASCII code unit cannot match an ASCII class through its low byte", () => {
    for (const length of [7, 15, 16, 17, 31, 32, 33]) {
        const filler = "x".repeat(length);
        for (const unit of ["\u0141", "\u8030", "\uff78", "\ud841", "\uff7f"]) {
            const text = filler + unit + filler;
            expect(/[A-W0-9\x7f]/.test(text)).toBeFalse();
            expect(/[^a-z]/.exec(text).index).toBe(length);
            const pattern = /[A-W0-9\x7f]/g;
            pattern.lastIndex = 1;
            expect(pattern.exec("A" + text + "Q").index).toBe(1 + text.length);
        }
    }
});

test("an ASCII class selects the first matching lane across all high nibbles", () => {
    const member = /[\x01\x11!1AQaq]/;
    const nonMember = /[^\x01\x11!1AQaq]/;
    for (let i = 0; i < 16; ++i) {
        const unit = String.fromCharCode(16 * i + 1);
        const text = "0".repeat(i) + unit + "A".repeat(17);
        expect(member.exec(text).index).toBe(i < 8 ? i : i + 1);
        const complement = "a".repeat(i) + unit + "\u0101".repeat(17);
        expect(nonMember.exec(complement).index).toBe(i < 8 ? i + 1 : i);
    }
});

test("a single character class updates legacy properties only on success", () => {
    const pattern = /[,;]/;
    /(old)/.exec("old");
    expect(pattern.test("nothing")).toBeFalse();
    expect(RegExp.$1).toBe("old");
    expect(pattern.test("🦉;after")).toBeTrue();
    expect(pattern.test("nothing")).toBeFalse();
    expect(RegExp.$1).toBe("");
    expect(RegExp.lastMatch).toBe(";");
    expect(RegExp.leftContext).toBe("🦉");
    expect(RegExp.rightContext).toBe("after");
    expect(pattern.exec("x,y").index).toBe(1);

    expect(/[,;]/y.exec("x,y")).toBeNull();
    expect(/[^,;]/u.exec("🐝")[0]).toBe("🐝");
    expect(/(x)?[,;]/.exec(";")[1]).toBeUndefined();
    expect(/(x)?[,;]/.exec("x;")[1]).toBe("x");
});

test("a global character class searches from lastIndex in code units", () => {
    const pattern = /[,;]/g;
    pattern.lastIndex = 1;
    expect(pattern.exec(",🦉;").index).toBe(3);
    expect(pattern.lastIndex).toBe(4);
    expect(pattern.test(",🦉;")).toBeFalse();
    expect(pattern.lastIndex).toBe(0);
});
