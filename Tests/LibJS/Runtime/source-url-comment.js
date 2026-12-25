const THROW = "throw new Error('oops');";

function innermostFrame(run) {
    try {
        run();
    } catch (error) {
        return error.stack.split("\n")[1].trim();
    }
    return undefined;
}

const frameOfEval = source => innermostFrame(() => (0, eval)(source));

describe("code with a sourceURL comment", () => {
    test("indirect eval", () => {
        expect(frameOfEval(`${THROW}\n//# sourceURL=app/main.js`)).toBe("at app/main.js:1:7");
    });

    test("direct eval", () => {
        expect(innermostFrame(() => eval(`${THROW}\n//# sourceURL=direct.js`))).toBe("at direct.js:1:7");
    });

    test("dynamic function", () => {
        const dynamicFunction = new Function("a", `${THROW}\n//# sourceURL=dynamic.js`);
        expect(innermostFrame(dynamicFunction)).toBe("at anonymous (dynamic.js:3:7)");
    });

    test("function that is compiled when it is first called", () => {
        const outer = (0, eval)(`(() => function inner() {\n${THROW}\n})\n//# sourceURL=lazy.js`);
        expect(innermostFrame(outer())).toBe("at inner (lazy.js:2:7)");
    });

    test("comment in a function", () => {
        expect(frameOfEval(`(function f() {\n${THROW}\n//# sourceURL=inside.js\n})()`)).toBe("at f (inside.js:2:7)");
    });

    test("code after the comment", () => {
        expect(frameOfEval(`//# sourceURL=first.js\n${THROW}`)).toBe("at first.js:2:7");
    });

    test("code on the line of the comment", () => {
        expect(frameOfEval(`${THROW} //# sourceURL=same-line.js`)).toBe("at same-line.js:1:7");
    });

    test("last name counts", () => {
        expect(frameOfEval(`${THROW}\n//# sourceURL=a.js\n//# sourceURL=b.js`)).toBe("at b.js:1:7");
    });

    test("accepted forms", () => {
        for (const [comment, name] of [
            ["//@ sourceURL=old.js", "old.js"],
            ["//# sourceURL=blanks.js \t", "blanks.js"],
            ["//# sourceURL=webpack://app/./a.js?b#c", "webpack://app/./a.js?b#c"],
            ["//# sourceURL=\u00e4\u{1f600}.js", "\u00e4\u{1f600}.js"],
        ]) {
            expect(frameOfEval(`${THROW}\n${comment}`)).toBe(`at ${name}:1:7`);
        }
    });

    test("ignored forms", () => {
        for (const comment of [
            "//# sourceURL=",
            "//# sourceURL= ",
            "//# sourceURL=a b.js",
            "//#sourceURL=a.js",
            "//# sourceurl=a.js",
            "//# sourceURL",
            "//#",
            "// text //# sourceURL=a.js",
            "/*# sourceURL=a.js */",
            "'//# sourceURL=a.js'",
        ]) {
            expect(frameOfEval(`${THROW}\n${comment}`)).toBe("at :1:7");
        }
    });
});
