// A search can end early if the last character of the input cannot be the last one of a match.

test("a class right before the end", () => {
    expect(/\s$/.exec("a b c")).toBeNull();
    expect(/\s$/.exec("a b c ").index).toBe(5);
    expect(/[ \t\r\n]+$/.exec("a  \t\n").index).toBe(1);
    expect(/[^a-c]$/.exec("xyzc")).toBeNull();
    expect(/[^a-c]$/.exec("abcd").index).toBe(3);
    expect(/(\d)$/.exec("a1b2")[1]).toBe("2");
    expect(/\s$/.exec("")).toBeNull();
});

test("characters outside of ASCII", () => {
    expect(/\s$/.exec("a\u00a0").index).toBe(1);
    expect(/\s$/.exec("a\u2003").index).toBe(1);
    expect(/k$/i.exec("a\u212a")).toBeNull();
    expect(/k$/iu.exec("a\u212a").index).toBe(1);
    expect(/[^a]$/u.exec("a\u{1f600}").index).toBe(1);
});

test("ends that need no character of the class", () => {
    expect(/\s*$/.exec("ab").index).toBe(2);
    expect(/\s?$/.exec("ab").index).toBe(2);
    expect(/\s$|b/.exec("ab").index).toBe(1);
    expect(/(?:\s|b)$/.exec("ab").index).toBe(1);
    expect(/\s$/m.exec("a \nb").index).toBe(1);
    expect(/a(?=b)$|b$/.exec("ab").index).toBe(1);
    expect(/(?<=b)$/.exec("ab").index).toBe(2);
    expect(/(b)\1$/.exec("abb").index).toBe(1);
});

test("ignoring case, sticky and global", () => {
    expect(/[a-c]$/i.exec("xB").index).toBe(1);
    const sticky = /\d$/y;
    sticky.lastIndex = 1;
    expect(sticky.test("a1")).toBeTrue();
    expect("a1 b2".replace(/\d$/g, "-")).toBe("a1 b-");
    expect("a1 b".replace(/\d$/g, "-")).toBe("a1 b");
});

test("searching long text for one of two characters", () => {
    for (const filler of ["x", "\u3042"]) {
        for (let length = 0; length < 40; ++length) {
            const text = filler.repeat(length);
            expect((text + "\n" + text + "\r\n").split(/\r\n?|\n/)).toEqual([text, text, ""]);
            expect((text + "\u3002" + text).search(/\u3002|\u3001/)).toBe(length);
            expect((text + "\u3042\u3044").search(/\u3044/)).toBe(length + 1);
            expect(text.search(/\r|\n/)).toBe(-1);
        }
    }
});
