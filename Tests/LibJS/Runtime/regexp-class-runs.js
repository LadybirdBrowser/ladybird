// The runs of characters in a class, found one character at a time.
function matchesOfRuns(text, isInClass, min, max) {
    const matches = [];
    let start = 0;
    while (start < text.length) {
        let end = start;
        while (end < text.length && end - start < max && isInClass(text[end])) ++end;
        if (end - start >= min) matches.push(`${start}:${text.slice(start, end)}`);
        start = Math.max(end, start + 1);
    }
    return matches;
}

function matchesOf(regexp, text) {
    return [...text.matchAll(regexp)].map(match => `${match.index}:${match[0]}`);
}

const whitespace = " \t\n\v\f\r\u00a0\u1680\u2003\u2028\u3000\ufeff";
const word = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_";
const classes = [
    ["[ab]", c => "ab".includes(c)],
    ["[^ab]", c => !"ab".includes(c)],
    ["[a\u00e4\u3042]", c => "a\u00e4\u3042".includes(c)],
    ["[^a\u00e4\u3042]", c => !"a\u00e4\u3042".includes(c)],
    ["\\s", c => whitespace.includes(c)],
    ["\\S", c => !whitespace.includes(c)],
    ["\\d", c => "0123456789".includes(c)],
    ["\\D", c => !"0123456789".includes(c)],
    ["\\w", c => word.includes(c)],
    ["\\W", c => !word.includes(c)],
    ["a", c => c === "a"],
    ["\u3042", c => c === "\u3042"],
    [".", c => !"\n\r\u2028\u2029".includes(c)],
];
const quantifiers = [
    ["", 1, 1],
    ["+", 1, Infinity],
    ["{2,}", 2, Infinity],
    ["{2,3}", 2, 3],
];

function checkText(text) {
    for (const [source, isInClass] of classes) {
        for (const [quantifier, min, max] of quantifiers) {
            const expected = matchesOfRuns(text, isInClass, min, max);
            expect(matchesOf(new RegExp(source + quantifier, "g"), text)).toEqual(expected);

            const first = new RegExp(source + quantifier).exec(text);
            expect(first === null ? undefined : `${first.index}:${first[0]}`).toBe(expected[0]);

            let count = 0;
            text.replace(new RegExp(source + quantifier, "g"), () => ++count);
            expect(count).toBe(expected.length);
        }
    }
}

test("runs at each place in a block, up to the end of the input", () => {
    for (const run of ["a", "aaaa", " \t", "7_"]) {
        for (let before = 0; before < 18; ++before) checkText("-".repeat(before) + run);
    }
});

test("runs across blocks", () => {
    checkText("a".repeat(16));
    checkText("a".repeat(32) + "-");
    checkText("--" + "a".repeat(40) + "-b" + "ab".repeat(9));
    checkText("Two  words,\n and 1234567 more \t of them.\r\n".repeat(3));
});

test("characters outside ASCII", () => {
    checkText("a\u00a0\u00e4 b");
    checkText("\u00e4\u00a0a ".repeat(9));
    checkText("a\u3042\u3042\u2028 \u1680\u4e00\ufeff\uff41".repeat(5));
    // The low bytes of these are "a", " " and "0".
    checkText("\u0161\u0120\u0130a 0".repeat(6));
    checkText("\ud83d\ude00a \ud83d".repeat(6));
});

test("characters outside the BMP with the u flag", () => {
    const text = "\u{1f600}a\u{1f600}\u{1f600} ".repeat(5);
    expect(text.match(/[\u{1f600}]+/gu)).toEqual(Array.from({ length: 10 }, (_, i) => "\u{1f600}".repeat(1 + (i % 2))));
    expect(text.match(/[^a ]/gu).length).toBe(15);
    expect(text.match(/\S/gu).length).toBe(20);
});

test("a start position in the middle of a run", () => {
    const text = "aaaaaaaaaaaaaaaaaaaaaa b";
    const regexp = /a+/g;
    regexp.lastIndex = 5;
    expect(regexp.exec(text)[0].length).toBe(17);
    const sticky = /a{2}/gy;
    expect(text.match(sticky).length).toBe(11);
});
