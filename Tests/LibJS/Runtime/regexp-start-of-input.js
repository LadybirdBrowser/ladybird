describe("patterns that only match at the start of the input", () => {
    test("the first characters decide", () => {
        const onEvent = /^on[^a-z]/;
        expect(["onClick", "on:x", "one", "o", "on", "", "class", "nO", " onClick"].map(s => onEvent.test(s))).toEqual([
            true,
            true,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        ]);
        expect("-ms-color".replace(/^-ms-/, "ms-")).toBe("ms-color");
        expect("color-ms-".replace(/^-ms-/, "ms-")).toBe("color-ms-");
    });

    test("alternatives, optional parts and repeated anchors", () => {
        expect(/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.exec("HTTP://x")[0]).toBe("HTTP:");
        expect(/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.exec("//x")[0]).toBe("//");
        expect(/^(?:[a-z][a-z0-9+.-]*:|\/\/)/i.exec("/x")).toBeNull();
        expect(/^\s*(\d+)/.exec("42")[1]).toBe("42");
        expect(/^\s*(\d+)/.exec("  42")[1]).toBe("42");
        expect(/^-?(?:^a|b)/.exec("a")[0]).toBe("a");
        expect(/^-?(?:^a|b)/.exec("-b")[0]).toBe("-b");
        expect(/^-?(?:^a|b)/.exec("-a")).toBeNull();
        expect(/^(?=a)(.)/.exec("ab")[1]).toBe("a");
        expect(/^(?!a)b/.exec("b")[0]).toBe("b");
        expect(/^\bab/.exec("ab")[0]).toBe("ab");
        expect(/^(a)?\1b/.exec("b")[0]).toBe("b");
    });

    test("patterns that match without a character", () => {
        expect(/^/.exec("")[0]).toBe("");
        expect(/^a?/.exec("b")[0]).toBe("");
        expect(/^a?$/.exec("")[0]).toBe("");
        expect(/^a?$/.exec("b")).toBeNull();
        expect("b".replace(/^/g, "a")).toBe("ab");
    });

    test("one character", () => {
        expect(/^a/.test("a")).toBeTrue();
        expect(/^ab?/.exec("ac")[0]).toBe("a");
        expect(/^ab*/.exec("a")[0]).toBe("a");
        expect(/^[ab]{2}/.test("a")).toBeFalse();
    });

    test("characters that are not ASCII", () => {
        expect(/^k\w/i.test("\u212aa")).toBeFalse();
        expect(/^k\w/iu.test("\u212aa")).toBeTrue();
        expect(/^[^a]b/u.exec("\u{1f600}b")[0]).toBe("\u{1f600}b");
        expect(/^.b/.test("\u{1f600}b")).toBeFalse();
        expect(/^é/.test("éa")).toBeTrue();
    });

    test("the start of a line, and other start positions", () => {
        expect(/^b/m.exec("a\nb").index).toBe(2);
        expect(/(?m:^b)/.exec("a\nb").index).toBe(2);
        expect(/(?m:^)b/.exec("b")[0]).toBe("b");
        const global = /^a/g;
        expect("aa".match(global)).toEqual(["a"]);
        global.lastIndex = 1;
        expect(global.exec("aa")).toBeNull();
        expect(global.lastIndex).toBe(0);
        const sticky = /^a/y;
        expect(sticky.test("aa")).toBeTrue();
        expect(sticky.test("aa")).toBeFalse();
    });
});

describe("patterns that can match at the start of the input and elsewhere", () => {
    const trim = /^[\x20\t\r\n\f]+|((?:^|[^\\])(?:\\.)*)[\x20\t\r\n\f]+$/g;

    test("trimming a selector", () => {
        expect(".toggle ".replace(trim, "$1")).toBe(".toggle");
        expect("  .toggle".replace(trim, "$1")).toBe(".toggle");
        expect(" .a .b\t\n".replace(trim, "$1")).toBe(".a .b");
        expect(".a\\  ".replace(trim, "$1")).toBe(".a\\ ");
        expect("\\ ".replace(trim, "$1")).toBe("\\ ");
        expect("a ".replace(trim, "$1")).toBe("a");
        expect("é ".replace(trim, "$1")).toBe("é");
        expect("\u{1f600} ".replace(trim, "$1")).toBe("\u{1f600}");
        expect(["", " ", "a", "ab", "\\", "é"].map(s => s.replace(trim, "$1"))).toEqual(["", "", "a", "ab", "\\", "é"]);
    });

    test("a match of one character only at the start", () => {
        const pattern = /(?:^|[ab])c/;
        expect(["c", "xc", "ac", "xbc", "cx", "xcac", "é", "éc"].map(s => s.search(pattern))).toEqual([
            0, -1, 0, 1, 0, 2, -1, -1,
        ]);
        expect(/(?:^|x)(?:é|c)/.exec("éc")[0]).toBe("é");
        expect(/(?:^|[^c])é/.exec("aé")[0]).toBe("aé");
    });

    test("optional characters and empty matches", () => {
        expect(/(?:^a?|b)c?/.exec("d").index).toBe(0);
        expect(/(?:^|b)c?$/.exec("ab").index).toBe(1);
        expect(/(?:^|b)c?$/.exec("")[0]).toBe("");
        expect(/(?:^|b)[cd]{2}/.exec("cbcd").index).toBe(1);
        expect(/(?:^|b)[cd]{2}/.exec("cdb")[0]).toBe("cd");
        expect(/(?:^|b)[cd]+e/.exec("xbdce").index).toBe(1);
        expect("cxc".replace(/(?:^|x)c/g, "-")).toBe("--");
        expect(["xxd", "xxa", "xa1", "d"].map(s => s.search(/(?:[ab]\d|[cd])/))).toEqual([2, -1, 1, 0]);
    });

    test("letter case and the start of a line", () => {
        expect(/(?:^|x)ab/i.exec("AB")[0]).toBe("AB");
        expect(/(?:^|x)k[ab]/iu.exec("\u212aa")[0]).toBe("\u212aa");
        expect(/(?:^|x)ab/m.exec("a\nab").index).toBe(2);
    });

    test("many alternatives", () => {
        const names = Array.from({ length: 40 }, (_, i) => `[${String.fromCharCode(97 + (i % 26))}]${i}`);
        const pattern = new RegExp(`(?:^|-)(?:${names.join("|")})`);
        expect(["a0", "b27", "x-c2", "c3", "xa0"].map(s => s.search(pattern))).toEqual([0, 0, 1, -1, -1]);
        const unprefixed = new RegExp(`(?:${names.join("|")})`);
        expect(["a0", "b27", "x-c2", "c3", "xa0"].map(s => s.search(unprefixed))).toEqual([0, 0, 2, -1, 1]);
        const oneCharacterOrMore = new RegExp(`(?:${names.join("|")}|[#%])`);
        expect(["#", "xx%", "xa", "xa0"].map(s => s.search(oneCharacterOrMore))).toEqual([0, 2, -1, 1]);
    });
});
