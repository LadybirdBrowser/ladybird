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
