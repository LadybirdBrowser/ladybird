// Comparing a string that was just put together with another string of the same length does not have to build it first.

const samples = ["", "a", "item-", "x".repeat(40), "\u00e9t\u00e9 ".repeat(6), "\u{1f600} smile", "\ud83d", "\ude00"];

// Makes the same string in several ways, of which some are not one flat string yet.
function variants(start, end) {
    const flat = JSON.parse(JSON.stringify(start + end));
    const wide = ("\u4e2d" + flat).slice(1);
    const nested = start + end.slice(0, 1) + end.slice(1);
    const nestedRight = start + (end.slice(0, 1) + end.slice(1));
    const middle = flat.length >> 1;
    const splitElsewhere = () => flat.slice(0, middle) + flat.slice(middle);
    return [() => start + end, () => flat, () => wide, () => nested, () => nestedRight, splitElsewhere];
}

test("equal strings", () => {
    for (const start of samples) {
        for (const end of samples) {
            const all = variants(start, end);
            for (const left of all) {
                for (const right of all) {
                    expect(left() === right()).toBeTrue();
                    expect(left() == right()).toBeTrue();
                    expect(left() !== right()).toBeFalse();
                    const [kept, other] = [left(), right()];
                    for (let i = 0; i < 3; ++i) {
                        expect(kept === other).toBeTrue();
                        expect(kept === start + end).toBeTrue();
                    }
                }
            }
        }
    }
});

test("different strings of the same length", () => {
    const start = "some start ".repeat(3);
    const end = "and the end".repeat(3);
    const all = variants(start, end);
    const others = [
        ["S" + start.slice(1), end],
        [start.slice(0, -1) + "!", end],
        [start, "A" + end.slice(1)],
        [start, end.slice(0, -1) + "D"],
        [start, end.slice(0, -1) + "\u4e2d"],
        [start, end.slice(0, -1) + "\u00e9"],
    ];
    for (const [otherStart, otherEnd] of others) {
        for (const left of all) {
            for (const right of variants(otherStart, otherEnd)) {
                expect(left() === right()).toBeFalse();
                expect(right() === left()).toBeFalse();
            }
        }
    }
});

test("names with the same endings in a list", () => {
    // The names are too long to be stored inline, but the keys are not, so each name is a rope of two flat halves.
    const keys = ["alpha", "gamma", "delta", "kappa"].map(key => `${key}.with.a.much.longer.name`);
    const names = keys.flatMap(key => [key + ":change", key + ":before"]);
    for (let round = 0; round < 3; ++round) {
        keys.forEach((key, index) => {
            expect(names.indexOf(key + ":change")).toBe(index * 2);
            expect(names.findIndex(name => name === key + ":before")).toBe(index * 2 + 1);
            expect(names.findIndex(name => name === key + ":chance")).toBe(-1);
        });
    }
});

test("compared strings are still usable as strings and keys", () => {
    // The key is too long to be stored inline, so it starts out as two halves.
    const start = "property-of-".repeat(3);
    const object = { "property-of-property-of-property-of-objects-1": 1 };
    const key = start + "objects-1";
    expect(key === "property-of-property-of-property-of-objects-2").toBeFalse();
    expect(object[key]).toBe(1);
    expect(key === "property-of-property-of-property-of-objects-1").toBeTrue();
    expect(key.length).toBe(45);
    expect(key.charAt(36)).toBe("o");
});
