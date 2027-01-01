// Strings joined with + are put together only when their characters are read, whatever the order they were joined in.

const pieceCount = 100;

function pieces(otherIndex = -1, otherPiece = "") {
    const list = [];
    for (let i = 0; i < pieceCount; ++i) list.push(i === otherIndex ? otherPiece : `[piece ${i}]`);
    return list;
}

function append(list) {
    let result = "";
    for (const piece of list) result = result + piece;
    return result;
}

function prepend(list) {
    let result = "";
    for (let i = list.length - 1; i >= 0; --i) result = list[i] + result;
    return result;
}

function joinHalves(list) {
    if (list.length === 1) return list[0];
    const middle = list.length >> 1;
    return joinHalves(list.slice(0, middle)) + joinHalves(list.slice(middle));
}

function growOnBothSides(list) {
    const middle = list.length >> 1;
    let result = list[middle];
    for (let distance = 1; distance <= middle; ++distance) {
        result = list[middle - distance] + result;
        if (middle + distance < list.length) result = result + list[middle + distance];
    }
    return result;
}

const orders = { append, prepend, joinHalves, growOnBothSides };

for (const [name, join] of Object.entries(orders)) {
    test(`${name}: ASCII pieces`, () => {
        const list = pieces();
        expect(join(list)).toBe(list.join(""));
    });

    test(`${name}: one piece that is not ASCII`, () => {
        for (const piece of ["[é]", "[\u{1f41e}]", "[é\u{1f41e}]"]) {
            for (const index of [0, 1, pieceCount >> 1, pieceCount - 2, pieceCount - 1]) {
                const list = pieces(index, piece);
                expect(join(list)).toBe(list.join(""));
            }
        }
    });

    test(`${name}: a part is read before the whole`, () => {
        const list = pieces();
        const part = join(list);
        const whole = part + "-" + part;
        expect(part.charCodeAt(0)).toBe("[".charCodeAt(0));
        expect(whole).toBe(list.join("") + "-" + list.join(""));
    });

    test(`${name}: pieces that are slices of other strings`, () => {
        const text = "abcdefghijklmnopqrstuvwxyz".repeat(8);
        const list = [];
        for (let i = 0; i < pieceCount; ++i) list.push(text.substring(i, i + 40));
        expect(join(list)).toBe(list.join(""));
    });
}

test("thousands of pieces in mixed storage widths", () => {
    const narrowSlice = ["\u0100", "a\xff".repeat(600)].join("").slice(1);
    for (const parts of [
        ["ab"],
        ["a\xff"],
        ["a\u0100"],
        [narrowSlice],
        ["a", "\xff", "\u0100", "\ud800"],
        ["\u0100", "\xff", "a", "\udc00"],
    ]) {
        const list = Array.from({ length: 4096 }, (_, i) => (i % 2 ? String(i) : parts[(i / 2) % parts.length]));
        const expected = list.join("");
        for (const join of Object.values(orders)) {
            expect(join(list)).toBe(expected);
        }
    }
});

test("shared halves with a final piece", () => {
    for (const unit of ["a", "\xff", "\u2192"]) {
        let string = "a" + unit;
        for (let i = 0; i < 14; ++i) string += string;
        string += "a" + unit;
        expect(string / 1).toBeNaN();
        expect(string).toBe(("a" + unit).repeat(2 ** 14 + 1));
    }
});
