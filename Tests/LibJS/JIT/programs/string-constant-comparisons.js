// Compiled code compares values with string constants without looking at the constant where it is interned, which long
// constants are not. The values here are the constant itself, equal strings of every representation, strings that
// differ from it, and other values.

const LONG = "x".repeat(300);

// The same comparisons with a short constant, one that is no short string, and one that is too long to be interned.
const compare = new Function(
    "value",
    `return [
        value === "a",
        value === "div",
        value !== "div",
        "a constant of some length" === value,
        value === "\u00e9t\u00e9",
        value === "",
        value === "${LONG}",
        value !== "${LONG}",
    ].map(Number).join("");`
);
const compareWithLongConstantOnly = new Function("value", `return value === "${LONG}" ? 1 : 0;`);

function pick(value) {
    switch (value) {
        case "div":
            return 1;
        case "a constant of some length":
            return 2;
        case "":
            return 3;
        default:
            return 4;
    }
}

const contents = [
    "",
    "a",
    "b",
    "div",
    "dov",
    "a constant of some length",
    "a constant of same length",
    "\u00e9t\u00e9",
];
contents.push("\u4e00", LONG, LONG.slice(1) + "y", LONG + "x");

const values = [undefined, null, true, 0, 1.5, 10n, Symbol("div"), { toString: () => "div" }];
for (const content of contents) {
    const half = content.length >> 1;
    values.push(content);
    values.push(content.slice(0, half) + content.slice(half));
    values.push(("<" + content + ">").slice(1, -1));
    values.push([...content].join(""));
    values.push(String.fromCharCode(...content.split("").map(character => character.charCodeAt(0))));
}

let lines;
for (let round = 0; round < 300; ++round) {
    lines = values.map(value => `${compare(value)} ${compareWithLongConstantOnly(value)} ${pick(value)}`);
}
console.log(lines.join("\n"));
