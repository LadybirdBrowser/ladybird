// A typed array answers for canonical numeric strings that are no array indices ("-0", "1.5", "-1", "Infinity",
// "NaN") itself, whatever its prototype chain holds. Property caches that saw an ordinary object with the same
// prototype find such a name in the chain must not apply that to a typed array.

const numericStrings = ["-0", "1.5", "-1", "Infinity", "NaN"];

function readKeyed(object, key) {
    return object[key];
}

function writeKeyed(object, key, value) {
    object[key] = value;
}

describe("reads of names that a typed array answers for", () => {
    test("by key, after an ordinary object with %Int8Array.prototype% found them there", () => {
        for (const key of numericStrings) Int8Array.prototype[key] = "inherited";
        try {
            const lookalike = Object.create(Int8Array.prototype);
            const typed = new Int8Array(2);
            for (let i = 0; i < 5; ++i) {
                for (const key of numericStrings) {
                    expect(readKeyed(lookalike, key)).toBe("inherited");
                    expect(readKeyed(typed, key)).toBeUndefined();
                }
            }
        } finally {
            for (const key of numericStrings) delete Int8Array.prototype[key];
        }
    });

    test("by key, on instances of a subclass, of data properties and getters", () => {
        class Bytes extends Uint8Array {}
        Object.defineProperty(Bytes.prototype, "-1", { value: "inherited" });
        Object.defineProperty(Bytes.prototype, "1.5", { get: () => "getter" });
        const lookalike = Object.create(Bytes.prototype);
        const bytes = new Bytes(2);
        for (let i = 0; i < 5; ++i) {
            expect(readKeyed(lookalike, "-1")).toBe("inherited");
            expect(readKeyed(bytes, "-1")).toBeUndefined();
            expect(readKeyed(lookalike, "1.5")).toBe("getter");
            expect(readKeyed(bytes, "1.5")).toBeUndefined();
        }
    });

    test("by name", () => {
        class Floats extends Float64Array {}
        Object.defineProperty(Floats.prototype, "-0", { value: "inherited" });
        Object.defineProperty(Floats.prototype, "NaN", { get: () => "getter" });
        const readMinusZero = object => object["-0"];
        const readNaN = object => object["NaN"];
        const lookalike = Object.create(Floats.prototype);
        const floats = new Floats(2);
        for (let i = 0; i < 5; ++i) {
            expect(readMinusZero(lookalike)).toBe("inherited");
            expect(readMinusZero(floats)).toBeUndefined();
            expect(readNaN(lookalike)).toBe("getter");
            expect(readNaN(floats)).toBeUndefined();
        }
    });

    test("other names still come from the prototype chain", () => {
        class Words extends Int16Array {}
        Words.prototype.kind = "words";
        const lookalike = Object.create(Words.prototype);
        const words = new Words(2);
        for (let i = 0; i < 5; ++i) {
            expect(readKeyed(lookalike, "kind")).toBe("words");
            expect(readKeyed(words, "kind")).toBe("words");
            expect(readKeyed(words, "length")).toBe(2);
        }
    });
});

describe("writes of names that a typed array answers for", () => {
    test("do not call a setter that an ordinary object with the same prototype calls", () => {
        class Bytes extends Uint8Array {}
        const calls = [];
        for (const key of numericStrings) {
            Object.defineProperty(Bytes.prototype, key, {
                set(value) {
                    calls.push(`${key}=${value}`);
                },
            });
        }
        const lookalike = Object.create(Bytes.prototype);
        const bytes = new Bytes(2);
        for (let i = 0; i < 3; ++i) {
            for (const key of numericStrings) {
                writeKeyed(lookalike, key, i);
                writeKeyed(bytes, key, 7);
            }
        }
        expect(calls).toEqual([0, 1, 2].flatMap(i => numericStrings.map(key => `${key}=${i}`)));
        for (const key of numericStrings) expect(Object.getOwnPropertyDescriptor(bytes, key)).toBeUndefined();
    });
});
