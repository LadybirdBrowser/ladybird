describe("literals with optional characters", () => {
    test("line breaks", () => {
        const text = "a\r\nb\rc\n\nd\r\r\ne";
        expect(text.split(/\r\n?|\n/)).toEqual(["a", "b", "c", "", "d", "", "e"]);
        expect(text.split(/\r?\n/)).toEqual(["a", "b\rc", "", "d\r", "e"]);
        expect(text.split(/\n|\r\n?/)).toEqual(["a", "b", "c", "", "d", "", "e"]);
        expect((text + "\u3042\r\n").split(/\r\n?|\n/)).toEqual(["a", "b", "c", "", "d", "", "e\u3042", ""]);
        expect("\r".split(/\r?\n/)).toEqual(["\r"]);
        expect("".split(/\r\n?|\n/)).toEqual([""]);
    });

    test("the longest match comes first if greedy, and the shortest if lazy", () => {
        expect(/ab?c?/.exec("xabcd")[0]).toBe("abc");
        expect(/ab?c?/.exec("xacd")[0]).toBe("ac");
        expect(/ab?c?/.exec("xabd")[0]).toBe("ab");
        expect(/ab?c?/.exec("xad")[0]).toBe("a");
        expect(/ab??c??/.exec("xabcd")[0]).toBe("a");
        expect(/ab??c/.exec("xabcd")[0]).toBe("abc");
        expect(/a?b??c?a/.exec("xabcab")[0]).toBe("abca");
        expect(/a?b??a/.exec("aba")[0]).toBe("aba");
        expect(/a?b??a/.exec("aaba")[0]).toBe("aa");
    });

    test("optional characters in several alternatives", () => {
        const url = /https?:|wss?:/;
        expect(["http:", "https:", "ws:", "wss:", "httpss:", "w:"].map(s => url.exec(s)?.[0])).toEqual([
            "http:",
            "https:",
            "ws:",
            "wss:",
            undefined,
            undefined,
        ]);
        expect("COLOR colour Colr".replace(/colou?r/gi, "x")).toBe("x x Colr");
    });

    test("patterns that match the empty string", () => {
        expect(/a?/.exec("b")[0]).toBe("");
        expect(/a?b?/.exec("cab")[0]).toBe("");
        expect("ab".replace(/x|b?/g, "-")).toBe("-a--");
    });

    test("other quantifiers, groups and many optional characters", () => {
        expect(/ab{0,1}/.exec("abb")[0]).toBe("ab");
        expect(/ab{0,2}/.exec("abbb")[0]).toBe("abb");
        expect(/ab{0,0}c/.exec("abcac")[0]).toBe("ac");
        expect(/ab{1}c?/.exec("aabc")[0]).toBe("abc");
        expect(/a(b)?c/.exec("abc")[1]).toBe("b");
        expect(/a?b?c?d?e?f?g?h?i?j/.exec("xacegij")[0]).toBe("acegij");
        expect(/a\u3042?b/.exec("a\u3042b")[0]).toBe("a\u3042b");
        expect(/a\u{1f600}?b/u.exec("xa\u{1f600}bab")[0]).toBe("a\u{1f600}b");
        expect(/a\u{1f600}?b/u.exec("a\ud83dbab")[0]).toBe("ab");
    });

    test("start positions", () => {
        const global = /ab?/g;
        expect("abaab".match(global)).toEqual(["ab", "a", "ab"]);
        global.lastIndex = 1;
        expect(global.exec("abaab").index).toBe(2);
        const sticky = /ab?/y;
        sticky.lastIndex = 1;
        expect(sticky.exec("abab")).toBeNull();
        sticky.lastIndex = 2;
        expect(sticky.exec("abab")[0]).toBe("ab");
    });
});
