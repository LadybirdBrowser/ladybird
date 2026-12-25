describe("alternatives that cannot match the next character", () => {
    test("an assertion of the start of the input", () => {
        const trim = /^[ \t\n]+|((?:^|[^\\])(?:\\.)*)[ \t\n]+$/g;
        expect(".toggle-all".replace(trim, "$1")).toBe(".toggle-all");
        expect("  .toggle-all\t".replace(trim, "$1")).toBe(".toggle-all");
        expect("label > a\\  ".replace(trim, "$1")).toBe("label > a\\ ");
        expect(/x(?:^a|b)/.exec("xaxb")[0]).toBe("xb");
    });

    test("the start of a line", () => {
        expect("a\na".replace(/(?:^a|b)/gm, "c")).toBe("c\nc");
        expect("a\na".replace(/(?m:(?:^a|b))/g, "c")).toBe("c\nc");
        expect("a\na".replace(/(?-m:(?:^a|b))/gm, "c")).toBe("c\na");
    });

    test("loops that need a character", () => {
        expect(/(?:\d+|[a-z]+?)x/.exec("1ax")[0]).toBe("ax");
        expect(/(?:\d+|)$/.exec("a")[0]).toBe("");
        expect(/(?:\d{2,}|\d)a/.exec("1a")[0]).toBe("1a");
        expect(/(?:[a-z]+?x|c)/.exec("ax")[0]).toBe("ax");
        expect(/(?:[a-z]+?x|1)/.exec("1ax")[0]).toBe("1");
    });

    test("loops that need no character", () => {
        expect(/(?:\d*|a)b/.exec("b")[0]).toBe("b");
        expect(/(?:\d*?a|c)/.exec("a")[0]).toBe("a");
    });
});
