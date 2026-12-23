test("a literal is an early error exactly when its pattern does not compile", () => {
    const patterns = [
        "a|b",
        "(?<x>a)\\k<x>",
        "\\k<x>",
        "(?<x>a)\\k<y>",
        "[a-z]+?",
        "a{2,1}",
        "a{1,2}",
        "(",
        ")",
        "a**",
        "[z-a]",
        "(?<x>a)(?<x>b)",
        "(?<x>a)|(?<x>b)",
        "\\u{110000}",
        "{1}",
        "\\1",
        "(?<=a)b",
        "(?<=a)*",
        "\\p{Nonsense}",
        "\\p{Letter}",
        "[a--b]",
        "[(]",
        "é\\é",
    ];
    for (const pattern of patterns) {
        for (const flags of ["", "i", "u", "v", "dgimsy"]) {
            let compiles = true;
            try {
                new RegExp(pattern, flags);
            } catch (error) {
                expect(error).toBeInstanceOf(SyntaxError);
                compiles = false;
            }
            const source = `() => /${pattern}/${flags}`;
            if (compiles) expect(source).toEval();
            else expect(source).not.toEval();
        }
    }
});
