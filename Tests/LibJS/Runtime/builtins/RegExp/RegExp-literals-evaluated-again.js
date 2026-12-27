test("every evaluation of a literal makes an object with its own state", () => {
    const objects = [];
    for (let i = 0; i < 5; ++i) {
        const regex = /a(b)?/g;
        expect(regex.lastIndex).toBe(0);
        expect(regex.exec("ab a")[1]).toBe("b");
        expect(regex.lastIndex).toBe(2);
        objects.push(regex);
    }
    expect(new Set(objects).size).toBe(5);
    expect(objects[0].exec("ab a").index).toBe(3);
    expect(objects[1].lastIndex).toBe(2);
});

test("compile() does not change what a literal evaluates to next", () => {
    for (let i = 0; i < 5; ++i) {
        const regex = /a/;
        expect(regex.test("a")).toBeTrue();
        expect(regex.test("b")).toBeFalse();
        regex.compile("b", "i");
        expect(regex.test("a")).toBeFalse();
        expect(regex.test("B")).toBeTrue();
    }
});

test("literals of one function with the same pattern and different flags", () => {
    const matches = string => [/^a$/.test(string), /^a$/i.test(string), /^a$/m.test(string), /^b$/i.test(string)];
    for (let i = 0; i < 5; ++i) {
        expect(matches("A")).toEqual([false, true, false, false]);
        expect(matches("a\nB")).toEqual([false, false, true, false]);
        expect(matches("B")).toEqual([false, false, false, true]);
    }
});

test("a literal evaluated again after its compiled regex went away", () => {
    const firstDigits = string => /(\d+)-?/.exec(string)[1];
    for (let i = 0; i < 4; ++i) {
        expect(firstDigits("ab 12-3")).toBe("12");
        expect(firstDigits("4")).toBe("4");
        gc();
        gc();
    }
});
