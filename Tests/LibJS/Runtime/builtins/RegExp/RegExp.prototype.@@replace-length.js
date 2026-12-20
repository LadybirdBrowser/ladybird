test("check the expansion of a replacement template before building an oversized string", () => {
    const input = "a".repeat(65536);
    expect(() => input.replace(/(.+)/g, "$1".repeat(16384))).toThrowWithMessage(
        RangeError,
        "string size must not overflow"
    );
    expect(() => input.replace(/.+/g, "$&".repeat(16384))).toThrowWithMessage(
        RangeError,
        "string size must not overflow"
    );

    // The upper bound can exceed the limit even when only a short capture is repeated.
    expect(input.replace(/(.).+/g, "$1".repeat(16384))).toBe("a".repeat(16384));
});

test("the combined expansion of multiple substitutions must fit in a string", () => {
    const input = "a".repeat(65536);
    expect(() => input.replace(/a/g, "$'")).toThrowWithMessage(RangeError, "string size must not overflow");
});

test("the length limit includes earlier substitutions and the text between matches", () => {
    const pattern = /a/g;
    const calls = [];
    let count = 0;
    pattern.exec = () => {
        if (count === 2) return null;
        const index = count++;
        return {
            0: "a",
            1: index === 0 ? "" : "b".repeat(65535),
            length: 2,
            index: index * 2,
            groups: {
                get tail() {
                    calls.push("get " + index);
                    return {
                        toString() {
                            calls.push("convert " + index);
                            return index === 0 ? "x".repeat(16382) : "";
                        },
                    };
                },
            },
        };
    };

    // The substitutions alone add up to the string length limit. The intervening "b" takes it one past.
    expect(() => "aba".replace(pattern, "$1".repeat(16384) + "$<tail>")).toThrowWithMessage(
        RangeError,
        "string size must not overflow"
    );
    expect(calls).toEqual(["get 0", "convert 0", "get 1", "convert 1"]);
});

test("named capture getters are only invoked once per substitution", () => {
    const input = "a".repeat(65536);
    let calls = 0;
    const pattern = /a/;
    pattern.exec = () => ({
        0: "a",
        index: 0,
        length: 1,
        groups: {
            get x() {
                ++calls;
                return calls % 2 === 0 ? "c" : "b";
            },
        },
    });
    const output = input.replace(pattern, "$<x>".repeat(4096));
    expect(output).toBe("bc".repeat(2048) + input.slice(1));
    expect(calls).toBe(4096);
});

test("repeated empty named captures preserve the order of later getters", () => {
    const pattern = /a/;
    const values = [undefined, "", "", "x", "x", undefined, "y", undefined];
    let calls = 0;
    pattern.exec = () => ({
        0: "a",
        index: 0,
        length: 1,
        groups: {
            get x() {
                return values[calls++];
            },
        },
    });
    expect("a".replace(pattern, "$<x>.".repeat(values.length))).toBe("...x.x..y..");
    expect(calls).toBe(values.length);
    expect("b".replace(/(?<a>a)?b/, "$<a>".repeat(16384))).toBe("");
});

test("a named capture getter can collect between numbered captures", () => {
    const prefix = "λ".repeat(4096);
    const pattern = /a/;
    pattern.exec = () => ({
        0: "a",
        1: "x".repeat(4096),
        2: "y".repeat(4096),
        index: prefix.length,
        length: 3,
        groups: {
            get middle() {
                gc();
                return "λ";
            },
        },
    });
    const result = (prefix + "ab").replace(pattern, "[$1:$<middle>:$2$1]");
    expect(result).toBe(prefix + "[" + "x".repeat(4096) + ":λ:" + "y".repeat(4096) + "x".repeat(4096) + "]b");
});

test("an overlapping match still runs named capture getters but its substitution is ignored", () => {
    const pattern = /a/g;
    const calls = [];
    let count = 0;
    pattern.exec = () => {
        if (count === 2) return null;
        const index = count++;
        return {
            0: "a",
            1: index === 0 ? "" : "b".repeat(65536),
            length: 2,
            index: 0,
            groups: {
                get tail() {
                    calls.push("get " + index);
                    return {
                        toString() {
                            calls.push("convert " + index);
                            return "x";
                        },
                    };
                },
            },
        };
    };

    expect("ab".replace(pattern, "$1".repeat(16384) + "$<tail>")).toBe("xb");
    expect(calls).toEqual(["get 0", "convert 0", "get 1", "convert 1"]);
});

test("a named capture can throw after earlier parts of the substitution exceed the string limit", () => {
    const pattern = /a/;
    pattern.exec = () => ({
        0: "a",
        1: "b".repeat(65536),
        index: 0,
        length: 2,
        groups: {
            get tail() {
                return {
                    toString() {
                        throw new TypeError("capture conversion");
                    },
                };
            },
        },
    });

    expect(() => "ab".replace(pattern, "$1".repeat(16384) + "$<tail>")).toThrowWithMessage(
        TypeError,
        "capture conversion"
    );
});
