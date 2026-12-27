// Text that is not Latin-1 is scanned several code units at a time, so put each character at each place of a string.
const filler = "\u0416";

function stringsWith(character) {
    const strings = [];
    for (let length = 1; length <= 20; ++length) {
        for (let index = 0; index < length; ++index)
            strings.push(filler.repeat(index) + character + filler.repeat(length - index - 1) + filler);
    }
    return strings;
}

test("characters that JSON escapes", () => {
    const escapes = [
        ['"', '\\"'],
        ["\\", "\\\\"],
        ["\n", "\\n"],
        ["\0", "\\u0000"],
        ["\x1f", "\\u001f"],
        ["\ud800", "\\ud800"],
        ["\udfff", "\\udfff"],
    ];
    for (const [character, escaped] of escapes) {
        const strings = stringsWith(character);
        const texts = strings.map(string => `"${string.replace(character, () => escaped)}"`);
        expect(strings.map(string => JSON.stringify(string))).toEqual(texts);
        expect(texts.map(text => JSON.parse(text))).toEqual(strings);
    }
});

test("characters next to the ones that JSON escapes", () => {
    for (const character of [" ", "!", "#", "[", "]", "\x7f", "\u0122", "\u225c", "\ud7ff", "\ue000", "\uffff"]) {
        const strings = stringsWith(character);
        const texts = strings.map(string => `"${string}"`);
        expect(strings.map(string => JSON.stringify(string))).toEqual(texts);
        expect(texts.map(text => JSON.parse(text))).toEqual(strings);
    }
});

test("characters that must be escaped", () => {
    for (const character of ["\n", "\0", "\x1f"]) {
        for (const string of stringsWith(character)) expect(() => JSON.parse(`"${string}"`)).toThrow(SyntaxError);
    }
});
