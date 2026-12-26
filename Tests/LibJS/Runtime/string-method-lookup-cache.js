test("cached lookups of methods on strings follow changes of String.prototype", () => {
    const lookUp = string => string.slice;
    const original = String.prototype.slice;

    try {
        for (let i = 0; i < 5; ++i) expect(lookUp("a")).toBe(original);
        expect(lookUp(String.prototype)).toBe(original);
        expect(lookUp("a")).toBe(original);

        const replacement = () => {};
        String.prototype.slice = replacement;
        expect(lookUp("a")).toBe(replacement);

        Object.defineProperty(String.prototype, "slice", {
            get() {
                "use strict";
                return typeof this;
            },
            configurable: true,
        });
        for (let i = 0; i < 5; ++i) expect(lookUp("a")).toBe("string");

        delete String.prototype.slice;
        for (let i = 0; i < 5; ++i) expect(lookUp("a")).toBeUndefined();

        Object.prototype.slice = replacement;
        for (let i = 0; i < 5; ++i) expect(lookUp("a")).toBe(replacement);
    } finally {
        delete Object.prototype.slice;
        Object.defineProperty(String.prototype, "slice", {
            value: original,
            writable: true,
            enumerable: false,
            configurable: true,
        });
    }

    for (let i = 0; i < 5; ++i) expect(lookUp("a")).toBe(original);
    expect(lookUp(1)).toBeUndefined();
});

test("a cached lookup on String.prototype itself also serves strings", () => {
    const lookUp = base => base.trim;
    for (let i = 0; i < 5; ++i) expect(lookUp(String.prototype)).toBe(String.prototype.trim);
    for (let i = 0; i < 5; ++i) expect(lookUp(" a ")).toBe(String.prototype.trim);
});
