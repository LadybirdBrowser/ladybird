describe("basic functionality", () => {
    test("returns the index of the first match", () => {
        expect(/b/[Symbol.search]("abcb")).toBe(1);
        expect(/x/[Symbol.search]("abc")).toBe(-1);
        expect("abcb".search(/c/g)).toBe(2);
        expect("abcb".search(/b/y)).toBe(-1);
    });

    test("restores lastIndex", () => {
        for (const regexp of [/b/, /b/g, /b/y]) {
            regexp.lastIndex = 3;
            expect(regexp[Symbol.search]("abcb")).toBe(regexp.sticky ? -1 : 1);
            expect(regexp.lastIndex).toBe(3);
            regexp.lastIndex = -0;
            regexp[Symbol.search]("abcb");
            expect(Object.is(regexp.lastIndex, -0)).toBeTrue();
        }
    });

    test("reads lastIndex that is no number", () => {
        const regexp = /b/g;
        let reads = 0;
        regexp.lastIndex = {
            valueOf() {
                ++reads;
                return 1;
            },
        };
        const lastIndex = regexp.lastIndex;
        expect(regexp[Symbol.search]("abcb")).toBe(1);
        expect(regexp.lastIndex).toBe(lastIndex);
        expect(reads).toBe(0);
    });

    test("updates the legacy static properties", () => {
        "xyz".search(/y(z)/);
        expect(RegExp.lastMatch).toBe("yz");
        expect(RegExp.$1).toBe("z");
    });

    test("calls an own exec", () => {
        const regexp = /b/;
        regexp.exec = () => ({ index: 42 });
        expect(regexp[Symbol.search]("abc")).toBe(42);
    });

    test("throws for a this value that is no object", () => {
        expect(() => RegExp.prototype[Symbol.search].call("b", "abc")).toThrow(TypeError);
    });
});
