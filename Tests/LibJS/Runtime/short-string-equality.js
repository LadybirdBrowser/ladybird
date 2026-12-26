// Short ASCII strings keep their characters in their own cell. They must be equal to each other, and to strings with
// other storage, however they were made.

function makeInEveryWay(text) {
    const half = text.length >> 1;
    const long = "<".repeat(40) + text + ">".repeat(40);
    return [
        text.slice(0, half) + text.slice(half),
        long.slice(40, 40 + text.length),
        JSON.parse(`"${text}"`),
        [...text].join(""),
        String.fromCharCode(...[...text].map(character => character.charCodeAt(0))),
        `${text.slice(0, 1)}${text.slice(1)}`,
        Object.keys({ [text]: 0 })[0],
    ];
}

const alphabet = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJ";

test("equal however they were made", () => {
    for (let length = 6; length <= 34; ++length) {
        const strings = makeInEveryWay(alphabet.slice(0, length));
        for (const lhs of strings) {
            for (const rhs of strings) expect(lhs === rhs).toBeTrue();
        }
    }
});

test("different in one character", () => {
    for (let length = 6; length <= 34; ++length) {
        const text = alphabet.slice(0, length);
        const strings = makeInEveryWay(text);
        for (const index of [0, length >> 1, length - 1]) {
            const others = makeInEveryWay(`${text.slice(0, index)}!${text.slice(index + 1)}`);
            for (const lhs of strings) {
                for (const rhs of others) expect(lhs === rhs).toBeFalse();
            }
        }
    }
});

test("different in length", () => {
    for (let length = 6; length <= 34; ++length) {
        const shorter = makeInEveryWay(alphabet.slice(0, length));
        const longer = makeInEveryWay(alphabet.slice(0, length + 1));
        shorter.forEach((string, index) => expect(string === longer[index]).toBeFalse());
    }
});
