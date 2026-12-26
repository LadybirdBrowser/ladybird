// Comparisons whose results only a branch uses go to the targets of the branch themselves. Each one runs often enough
// for compiled code, with values that every step of the comparison decides.

const iterations = 100;

function made(...parts) {
    return parts.join("");
}

function branchOnEqual(a, b) {
    if (a === b) return "equal";
    return "different";
}

function branchOnDifferent(a, b) {
    if (a !== b) return "different";
    return "equal";
}

function branchOnLiteral(a) {
    if (a === "a longer string") return "equal";
    return "different";
}

function branchOnDifferentLiteral(a) {
    if (a !== "a longer string") return "different";
    return "equal";
}

function branchOnSameValue(a, b) {
    if (Object.is(a, b)) return "equal";
    return "different";
}

function branchOnDifferentValue(a, b) {
    if (!Object.is(a, b)) return "different";
    return "equal";
}

function countEqual(strings, string) {
    let count = 0;
    for (let i = 0; i < strings.length; ++i) {
        if (strings[i] === string) continue;
        ++count;
    }
    return strings.length - count;
}

test("branches on the equality of strings", () => {
    for (let i = 0; i < iterations; ++i) {
        const suffix = String(i);
        const pairs = [
            ["key", "key", "equal"],
            ["key", "value", "different"],
            [made("k", suffix), made("k", suffix), "equal"],
            [made("k", suffix), made("j", suffix), "different"],
            [made("k", suffix), made("k", suffix, "k"), "different"],
            [made("a longer string ", suffix), "a longer string " + suffix, "equal"],
            [made("a longer string ", suffix), "a longer strinG " + suffix, "different"],
            [made("b longer string ", suffix), "a longer string " + suffix, "different"],
            [made("a \u{1f600} string ", suffix), "a \u{1f600} string " + suffix, "equal"],
            [made("a \u{1f600} string ", suffix), "a \u{1f601} string " + suffix, "different"],
        ];
        for (const [a, b, expected] of pairs) {
            expect(branchOnEqual(a, b)).toBe(expected);
            expect(branchOnDifferent(a, b)).toBe(expected);
        }
    }
});

test("branches on the equality of a value and a string literal", () => {
    const others = ["a longer strinG", "short", 1, 1.5, null, undefined, {}];
    for (let i = 0; i < iterations; ++i) {
        for (const text of ["a longer string", made("a longer ", "string"), "a longer " + made("str", "ing")]) {
            expect(branchOnLiteral(text)).toBe("equal");
            expect(branchOnDifferentLiteral(text)).toBe("equal");
        }
        const other = others[i % others.length];
        expect(branchOnLiteral(other)).toBe("different");
        expect(branchOnDifferentLiteral(other)).toBe("different");
    }
});

test("branches on Object.is()", () => {
    const object = {};
    const pairs = [
        [object, object, "equal"],
        [object, {}, "different"],
        [object, 1, "different"],
        [1, 1, "equal"],
        [1, 2, "different"],
        [1, "1", "different"],
        [NaN, NaN, "equal"],
        [0, -0, "different"],
        [1.5, 1.5, "equal"],
        [made("a longer ", "string"), "a longer string", "equal"],
        [made("a longer ", "strinG"), "a longer string", "different"],
        [undefined, null, "different"],
    ];
    for (let i = 0; i < iterations; ++i) {
        for (const [a, b, expected] of pairs) {
            expect(branchOnSameValue(a, b)).toBe(expected);
            expect(branchOnDifferentValue(a, b)).toBe(expected);
        }
    }
});

test("branches back to a loop header", () => {
    const strings = ["a", "b", "a", made("a longer ", "string"), "a longer string", "c"];
    for (let i = 0; i < iterations; ++i) {
        expect(countEqual(strings, "a")).toBe(2);
        expect(countEqual(strings, "a longer string")).toBe(2);
        expect(countEqual(strings, "d")).toBe(0);
    }
});
