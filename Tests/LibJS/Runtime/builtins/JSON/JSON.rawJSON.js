test("JSON.rawJSON basic functionality", () => {
    expect(Object.isExtensible(JSON.rawJSON)).toBeTrue();
    expect(typeof JSON.rawJSON).toBe("function");
    expect(Object.getPrototypeOf(JSON.rawJSON)).toBe(Function.prototype);
    expect(Object.getOwnPropertyDescriptor(JSON.rawJSON, "prototype")).toBeUndefined();

    expect(JSON.stringify(JSON.rawJSON(1))).toBe("1");
    expect(JSON.stringify(JSON.rawJSON(1.1))).toBe("1.1");
    expect(JSON.stringify(JSON.rawJSON(-1))).toBe("-1");
    expect(JSON.stringify(JSON.rawJSON(-1.1))).toBe("-1.1");
    expect(JSON.stringify(JSON.rawJSON(1.1e1))).toBe("11");
    expect(JSON.stringify(JSON.rawJSON(1.1e-1))).toBe("0.11");
    expect(JSON.stringify(JSON.rawJSON(null))).toBe("null");
    expect(JSON.stringify(JSON.rawJSON(true))).toBe("true");
    expect(JSON.stringify(JSON.rawJSON(false))).toBe("false");
    expect(JSON.stringify(JSON.rawJSON('"foo"'))).toBe('"foo"');

    expect(JSON.stringify({ 42: JSON.rawJSON(37) })).toBe('{"42":37}');
    expect(JSON.stringify({ x: JSON.rawJSON(1), y: JSON.rawJSON(2) })).toBe('{"x":1,"y":2}');
    expect(JSON.stringify({ x: { x: JSON.rawJSON(1), y: JSON.rawJSON(2) } })).toBe('{"x":{"x":1,"y":2}}');

    expect(JSON.stringify([JSON.rawJSON(1), JSON.rawJSON(1.1)])).toBe("[1,1.1]");
    expect(JSON.stringify([JSON.rawJSON('"1"'), JSON.rawJSON(true), JSON.rawJSON(null), JSON.rawJSON(false)])).toBe(
        '["1",true,null,false]'
    );
    expect(JSON.stringify([{ x: JSON.rawJSON(1), y: JSON.rawJSON(1) }])).toBe('[{"x":1,"y":1}]');
});

test("JSON.rawJSON keeps the original primitive text without normalizing it", () => {
    for (const text of ['"é"', '"\\u00e9"', '"a\uD800b"', '"😀"', "-0.00e+2", "true", "null"]) {
        for (const input of [text, JSON.parse(JSON.stringify(text)), ("prefix" + text + "suffix").slice(6, -6)]) {
            let conversions = 0;
            const raw = JSON.rawJSON({
                [Symbol.toPrimitive](hint) {
                    expect(hint).toBe("string");
                    ++conversions;
                    return input;
                },
            });
            expect(conversions).toBe(1);
            expect(raw.rawJSON).toBe(text);
            expect(JSON.stringify(raw)).toBe(text);
            expect(JSON.stringify(JSON.rawJSON(input))).toBe(text);
        }
    }
});

test("JSON.rawJSON creates a frozen object with a single own property", () => {
    const raw = JSON.rawJSON("1e400");
    expect(Object.getPrototypeOf(raw)).toBeNull();
    expect(Object.isFrozen(raw)).toBeTrue();
    expect(Reflect.ownKeys(raw)).toEqual(["rawJSON"]);
    expect(Object.getOwnPropertyDescriptor(raw, "rawJSON")).toEqual({
        value: "1e400",
        writable: false,
        enumerable: true,
        configurable: false,
    });
    expect(Reflect.set(raw, "rawJSON", "2")).toBeFalse();
    expect(Reflect.deleteProperty(raw, "rawJSON")).toBeFalse();
    expect(Reflect.defineProperty(raw, "other", { value: true })).toBeFalse();
    expect(JSON.stringify(raw)).toBe("1e400");
});

test("JSON.stringify retains raw strings across collection and calls a replacer for every array element", () => {
    const values = Array.from({ length: 300 }, (_, i) => JSON.rawJSON(i % 2 === 0 ? i + ".0" : '"✨' + i + '\\u0000"'));
    gc();
    const expected = values.map(value => value.rawJSON);
    expect(JSON.stringify(values)).toBe("[" + expected.join(",") + "]");
    const calls = [];
    const result = JSON.stringify(values, (key, value) => {
        if (JSON.isRawJSON(value)) {
            calls.push(key);
            if (key === "10") return JSON.rawJSON("1e400");
            if (key === "20") return undefined;
        }
        return value;
    });
    expected[10] = "1e400";
    expected[20] = "null";
    expect(calls).toEqual(Object.keys(values));
    expect(result).toBe("[" + expected.join(",") + "]");
});

test("JSON.rawJSON error cases", () => {
    expect(() => JSON.rawJSON(Symbol("123"))).toThrow(TypeError);
    expect(() => JSON.rawJSON(undefined)).toThrow(SyntaxError);
    expect(() => JSON.rawJSON({})).toThrow(SyntaxError);
    expect(() => JSON.rawJSON([])).toThrow(SyntaxError);

    const illegalChars = ["\n", "\t", "\r", " "];

    illegalChars.forEach(char => {
        expect(() => {
            JSON.rawJSON(`${char}123`);
        }).toThrow(SyntaxError);

        expect(() => {
            JSON.rawJSON(`123${char}`);
        }).toThrow(SyntaxError);
    });

    expect(() => {
        JSON.rawJSON("");
    }).toThrow(SyntaxError);
});

test("JSON.rawJSON parses its text as JSON", () => {
    expect(JSON.rawJSON("1e400").rawJSON).toBe("1e400");
    expect(JSON.stringify({ a: JSON.rawJSON("1e400") })).toBe('{"a":1e400}');
    expect(() => JSON.rawJSON('"\\x"')).toThrow(SyntaxError);
    expect(() => JSON.rawJSON("\uFEFF1")).toThrow(SyntaxError);
    expect(() => JSON.rawJSON("falsy")).toThrow(SyntaxError);
});
