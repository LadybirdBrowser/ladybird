// Calls `callback` in every 50th frame of a native recursion that ran out of stack, from the innermost one out.
function atDepthsOfFullStack(callback) {
    let frame = 0;
    function recurse() {
        try {
            [0].forEach(recurse);
        } catch {}
        if (frame++ % 50 === 0) callback();
    }
    recurse();
}

function nestedGroups(depth) {
    return "(".repeat(depth) + "a" + ")".repeat(depth);
}

// How many groups a pattern can nest with plenty of stack to spare here, which depends on the build.
function comfortableDepth() {
    for (let depth = 6000; depth > 1; depth = Math.floor(depth / 2)) {
        try {
            new RegExp(nestedGroups(depth));
            eval(`/${nestedGroups(depth)}/`);
            return Math.floor(depth / 2);
        } catch {}
    }
    return 1;
}

test("a regex that cannot compile for lack of stack throws instead of not matching", () => {
    const source = nestedGroups(comfortableDepth());
    const operations = {
        exec: regexp => regexp.exec("a") !== null,
        test: regexp => regexp.test("a"),
        match: regexp => "a".match(regexp) !== null,
        matchAll: regexp => !regexp.global || [..."a".matchAll(regexp)].length === 1,
        replace: regexp => "a".replace(regexp, "b") === "b",
        replaceWithFunction: regexp => "a".replace(regexp, () => "b") === "b",
        search: regexp => "a".search(regexp) === 0,
        split: regexp => "a".split(regexp).length > 1,
    };
    const messages = [
        "Call stack size limit exceeded",
        // NB: matchAll() and split() make a RegExp object of their own, whose constructor compiles the pattern.
        "RegExp compile error: pattern is nested too deeply",
    ];
    let salt = 0;
    for (const name in operations) {
        for (const flags of ["", "g", "y"]) {
            // NB: Each pattern is a new one, since compiled regexes are shared by pattern.
            const regexp = eval(`/${source}${"x?".repeat(++salt)}/${flags}`);
            let matches = 0;
            let mismatches = 0;
            let otherErrors = 0;
            atDepthsOfFullStack(() => {
                try {
                    regexp.lastIndex = 0;
                    if (operations[name](regexp)) ++matches;
                    else ++mismatches;
                } catch (error) {
                    if (!messages.includes(error.message)) ++otherErrors;
                }
            });
            expect(`${name} ${flags}: ${mismatches} ${otherErrors}`).toBe(`${name} ${flags}: 0 0`);
            expect(matches).toBeGreaterThan(0);
        }
    }
});
