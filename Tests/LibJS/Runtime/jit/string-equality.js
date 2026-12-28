// Repeat each comparison so it runs in compiled code with a low JIT threshold.

const iterations = 100;

function equals(a, b) {
    return a === b;
}

function looselyEquals(a, b) {
    return a == b;
}

function differs(a, b) {
    return a !== b;
}

function made(...parts) {
    return parts.join("");
}

describe("String equality in JIT code", () => {
    test("strict comparisons with string literals never coerce the other value", () => {
        function dispatch(value) {
            switch (value) {
                case "1":
                    return 1;
                case "a longer string":
                    return 2;
                default:
                    return 0;
            }
        }
        function differsFromLiteral(value) {
            return "a longer string" !== value;
        }
        for (let i = 0; i < iterations; ++i) {
            const text = made("a longer ", "string");
            expect(dispatch(text)).toBe(2);
            expect(dispatch("1")).toBe(1);
            expect(differsFromLiteral(text)).toBeFalse();
        }
        const object = {
            [Symbol.toPrimitive]() {
                throw new Error("unexpected conversion");
            },
        };
        for (const other of [1, 1n, true, null, undefined, Symbol(), object, new String("1")]) {
            expect(dispatch(other)).toBe(0);
            expect(differsFromLiteral(other)).toBeTrue();
        }
    });

    test("literal comparison preserves values live across content comparisons", () => {
        function compare(text, a, b, c, d) {
            const product = a * b;
            const sum = c + d;
            const matched = text === "a long string" || "a wide string" === text;
            return (matched ? product : -product) + sum;
        }
        for (let i = 0; i < iterations; ++i) {
            const suffix = i % 2 ? " string" : " strong";
            const text = made(i % 3 ? "a long" : "a wide", suffix);
            const product = (i + 0.5) * 1.5;
            expect(compare(text, i + 0.5, 1.5, i, 7)).toBe((i % 2 ? product : -product) + (i + 7));
        }
    });

    test("strings made at run time", () => {
        for (let i = 0; i < iterations; ++i) {
            const short = made("a", "b", String(i % 10));
            expect(equals(short, "ab" + (i % 10))).toBeTrue();
            expect(equals(short, "ab" + ((i + 1) % 10))).toBeFalse();
            expect(differs(short, "ab" + (i % 10))).toBeFalse();
            expect(looselyEquals(short, "ab" + (i % 10))).toBeTrue();
            expect(equals(short, "abc" + i)).toBeFalse();

            const long = made("a longer string ", String(i));
            expect(equals(long, "a longer string " + i)).toBeTrue();
            expect(equals(long, "a longer strinG " + i)).toBeFalse();
            expect(equals(long, "a longer string " + i + "!")).toBeFalse();
            expect(differs(long, "a longer strinG " + i)).toBeTrue();
            expect(looselyEquals(long, "a longer string " + i)).toBeTrue();

            const wide = made("🚲", String(i), " bicycle");
            expect(equals(wide, "🚲" + i + " bicycle")).toBeTrue();
            expect(differs(wide, "🚲" + i + " bicyclE")).toBeTrue();

            const rope = "left part " + i + " right part";
            expect(equals(rope, made("left part ", String(i), " right part"))).toBeTrue();
            expect(equals(rope, "left part " + i + " right parT")).toBeFalse();
            expect(equals(rope, "left part " + i + " right parts")).toBeFalse();
            expect(equals(rope, long)).toBeFalse();
            expect(differs(wide, "left part " + i + " right part")).toBeTrue();
        }
    });

    test("a matching prefix still needs the rest of the string", () => {
        for (let i = 0; i < iterations; ++i) {
            const text = made("café", "-au-lait", i);
            expect(equals(text, made("café-au-", "lait", i))).toBeTrue();
            expect(differs(text, made("cafè", "-au-lait", i))).toBeTrue();
            expect(equals(text, made("café-au-", "laid", i))).toBeFalse();
            expect(looselyEquals(text, made("café-au-", "laiĀ", i))).toBeFalse();
            expect(equals("αβγ".slice(i % 2), "αβγ".slice(i % 2))).toBeTrue();
        }
    });

    test("strings beyond ASCII and empty strings", () => {
        for (let i = 0; i < iterations; ++i) {
            expect(equals(made("é", "té"), "été")).toBeTrue();
            expect(equals(made("é", "té"), "eté")).toBeFalse();
            expect(equals(made("ab", "c"), made("a", "bc"))).toBeTrue();
            expect(equals(made(""), "")).toBeTrue();
            expect(equals(made(""), "x")).toBeFalse();
            expect(equals(made("x"), made("x"))).toBeTrue();
        }
    });

    test("strings and other values", () => {
        for (let i = 0; i < iterations; ++i) {
            expect(equals("1", 1)).toBeFalse();
            expect(looselyEquals("1", 1)).toBeTrue();
            expect(equals(made("ab"), { toString: () => "ab" })).toBeFalse();
            expect(looselyEquals(made("ab"), { toString: () => "ab" })).toBeTrue();
            expect(equals(made("null"), null)).toBeFalse();
        }
    });
});
