test("numbers", () => {
    const literals = [
        ["0", 0],
        ["-0", -0],
        ["-0.0", -0],
        ["7", 7],
        ["-7", -7],
        ["123456789", 123456789],
        ["-123456789", -123456789],
        ["1234567890", 1234567890],
        ["999999999999999", 999999999999999],
        ["1234567890123456", 1234567890123456],
        ["9007199254740993", 9007199254740992],
        ["0.1", 0.1],
        ["-0.5", -0.5],
        ["1.5", 1.5],
        ["123.456", 123.456],
        ["0.000001", 0.000001],
        ["0.30000000000000004", 0.30000000000000004],
        ["12345678.9012345", 12345678.9012345],
        ["0.123456789012345", 0.123456789012345],
        ["0.1234567890123456", 0.1234567890123456],
        ["1.0", 1],
        ["100000000000000.5", 100000000000000.5],
        ["1e3", 1000],
        ["1E-2", 0.01],
        ["1.5e+2", 150],
        ["0e5", 0],
        ["5e-324", 5e-324],
        ["1.7976931348623157e308", 1.7976931348623157e308],
        ["1e400", Infinity],
        ["123456789012345678901234567890", 1.2345678901234568e29],
        ["0.00000000000000000000000000001", 1e-29],
    ];
    for (const [literal, value] of literals) {
        expect(Object.is(JSON.parse(literal), value)).toBeTrue();
        expect(Object.is(JSON.parse("[" + literal + " ,1]")[0], value)).toBeTrue();
        expect(Object.is(JSON.parse('{"k":' + literal + "}").k, value)).toBeTrue();
    }
    for (const literal of ["01", "-", "1.", ".5", "1e", "1e+", "+1", "0x10", "1.e2", "--1", "00", "-01"]) {
        expect(() => JSON.parse(literal)).toThrow(SyntaxError);
        expect(() => JSON.parse("[" + literal + "]")).toThrow(SyntaxError);
    }
});

test("string values of every short length", () => {
    for (let length = 0; length <= 20; ++length) {
        const ascii = "abcdefghijklmnopqrstuvwxyz".slice(0, length);
        const other = "abcdefghijklmnopqrstuvwxyz".slice(1, length + 1);
        const text = JSON.stringify([ascii, other, ascii, { k: ascii, l: other }]);
        const parsed = JSON.parse(text);
        expect(parsed[0]).toBe(ascii);
        expect(parsed[1]).toBe(other);
        expect(parsed[2]).toBe(ascii);
        expect(parsed[3].k).toBe(ascii);
        expect(parsed[3].l).toBe(other);
        expect(JSON.stringify(JSON.parse(text))).toBe(text);
    }
    // Values that have the same length and differ in one place.
    const similar = [];
    for (let i = 0; i < 16; ++i) similar.push("x".repeat(i) + "y" + "x".repeat(15 - i));
    expect(JSON.parse(JSON.stringify(similar.concat(similar)))).toEqual(similar.concat(similar));
    // Values that are not ASCII, in a text that is.
    expect(JSON.parse('["caf\\u00e9","caf\\u00e9","\\u2603"]')).toEqual(["caf\u00e9", "caf\u00e9", "\u2603"]);
    expect(JSON.parse('["caf\u00e9","\u2603","on","on","caf\u00e9"]')).toEqual([
        "caf\u00e9",
        "\u2603",
        "on",
        "on",
        "caf\u00e9",
    ]);
});

test("short non-ASCII strings keep all their code units", () => {
    const values = ["☃", "é", "☺", "☃☃", "☃é", "é☃", "☃☃☃", "☃é☃", "☃☃é", "é☃☃"];
    const repeated = values.concat(values);
    expect(JSON.parse(JSON.stringify(repeated))).toEqual(repeated);
});

test("UTF-16 string values with the same first and last four code units", () => {
    const values = [];
    for (let length = 4; length <= 32; ++length) {
        const word = "質".repeat(length);
        values.push(word, word);
        for (let index = 4; index < length - 4; ++index)
            values.push(word.slice(0, index) + "a" + word.slice(index + 1), word);
    }
    expect(JSON.parse(JSON.stringify(values))).toEqual(values);
});

test("long strings with common prefixes and suffixes", () => {
    for (const unit of ["A", "質"]) {
        for (const length of [17, 33, 255, 256, 257]) {
            const word = unit.repeat(length);
            const other = word.slice(0, 9) + "b" + word.slice(10);
            const values = [word, word, other, other, word];
            expect(JSON.parse(JSON.stringify(values))).toEqual(values);
        }
    }
});

test("escaped values are compared after decoding and checked for malformed escapes", () => {
    const padding = "a".repeat(32);
    const quoted = escape => '"' + padding + escape + padding + '"';
    const text = "[" + [quoted("\\uDC00"), quoted("\\uDC01"), quoted("\\udc00")].join() + "]";
    const first = padding + "\udc00" + padding;
    const second = padding + "\udc01" + padding;
    expect(JSON.parse(text)).toEqual([first, second, first]);
    gc();
    expect(JSON.parse(text)).toEqual([first, second, first]);
    expect(() => JSON.parse(quoted("\\uDC0x"))).toThrow(SyntaxError);
});

test("ASCII bytes can match the sampled UTF-16 code units of a different string", () => {
    // The UTF-16 code unit U+4141 packs the same way as two ASCII A's.
    const ascii = "A".repeat(16);
    const end = "\u4141".repeat(4);
    const other = end + "A".repeat(8) + end;
    for (const string of [ascii, other, ascii, other]) {
        expect(JSON.parse(JSON.stringify(string))).toBe(string);
    }
});

test("repeated object shapes keep each object's property values in order", () => {
    const objects = JSON.parse(
        '[{"a":1,"b":2},{"a":3,"b":4},' +
            '{"a":1,"b":2,"c":3,"d":4,"e":5,"f":6},{"a":7,"b":8,"c":9,"d":10,"e":11,"f":12},' +
            '{"a":1,"b":2,"a":3,"0":4},{"a":5,"b":6,"a":7,"0":8}]'
    );
    expect(objects).toEqual([
        { a: 1, b: 2 },
        { a: 3, b: 4 },
        { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 },
        { a: 7, b: 8, c: 9, d: 10, e: 11, f: 12 },
        { 0: 4, a: 3, b: 2 },
        { 0: 8, a: 7, b: 6 },
    ]);
    expect(Object.keys(objects[5])).toEqual(["0", "a", "b"]);
});

test("Latin-1 strings and keys preserve each byte, including valid UTF-8 sequences", () => {
    const keys = ["é", "\xc3\xa9", "\xff", "naïve", "café".repeat(12)];
    const entries = keys.map(key => `"${key}":"${key}"`);
    const object = "{" + entries.join(",") + "}";
    for (const parsed of JSON.parse(`[${object},${object}]`)) {
        expect(Object.keys(parsed)).toEqual(keys);
        for (const key of keys) expect(parsed[key]).toBe(key);
    }

    for (const length of [0, 1, 7, 8, 15, 16, 31, 32, 63, 64]) {
        const prefix = "ÿ".repeat(length);
        const value = prefix + "ç";
        expect(JSON.parse(`"${value}"`)).toBe(value);
        expect(JSON.parse(`"${prefix}\\u00e7"`)).toBe(value);
        expect(() => JSON.parse(`"${prefix}\x1fç"`)).toThrow(SyntaxError);
    }
});

test("escaped property names and values keep their own decoded text", () => {
    for (const prefix of ["a", "ÿ", "☃"]) {
        const run = prefix.repeat(67);
        const first = '"' + run + "\\n\\t" + run + '\\u00eA"';
        const second = '"\\uD83D\\uDc26"';
        const pair = "{" + first + ":" + second + "," + second + ":" + first + "}";
        const text = "[" + pair + "," + pair + ',{"\\u0030":true,"0":null,"x":1,"\\u0078":2}]';
        const [left, right, last] = JSON.parse(text);
        const decoded = run + "\n\t" + run + "ê";
        expect(left).toEqual({ [decoded]: "🐦", "🐦": decoded });
        expect(right).toEqual(left);
        expect(last).toEqual({ 0: null, x: 2 });
    }
});

test("invalid code units after an escape are rejected", () => {
    for (const suffix of ["\\", "\\u", "\\u00", "\\u00X0", "\\u000İ", "\\Ů", "\x1f", "\n"]) {
        const text = '"\\t' + "a".repeat(32) + suffix;
        expect(() => JSON.parse(text)).toThrow(SyntaxError);
        expect(() => JSON.parse(text + '"')).toThrow(SyntaxError);
    }
});

test("predictions for wide and nested objects survive changes to the key sequence", () => {
    function record(length, offset) {
        const value = {};
        for (let i = 0; i < length; ++i) value["property" + i] = offset + i;
        return value;
    }
    const records = [];
    for (const width of [13, 35, 128, 129, 128, 64, 1]) {
        const first = record(width, 10);
        const second = record(width, 20);
        const changed = record(width - 1, 30);
        changed["property" + width] = 100;
        records.push(first, second, changed, { nested: first, next: [second, changed] });
    }
    for (const space of ["", "  "]) {
        const text = JSON.stringify(records, null, space);
        expect(JSON.parse(text)).toEqual(records);
        gc();
        expect(JSON.parse(text)).toEqual(records);
    }
});

test("matching prefixes still require complete keys, values and delimiters", () => {
    const row = '{"id":0,"other":{"id":1},"end":false}';
    const prefix = "[" + row + ",";
    const changed = '{"id":2,"other":{"id":3},"other":[1],"0":"first"}';
    expect(JSON.parse(prefix + changed + "]")[1]).toEqual({ 0: "first", id: 2, other: [1] });
    for (let i = 0; i < row.length; ++i) {
        expect(() => JSON.parse(prefix + row.slice(0, i) + "]")).toThrow(SyntaxError);
    }
});

test("predictions preserve indexed properties, duplicates and insertion order", () => {
    const row = value =>
        '{"b":1,"2":false,"a":null,"\\u0032":' +
        value +
        ',"4294967294":3,"4294967295":4,"-0":5,"b":' +
        value +
        ',"__proto__":7}';
    const changed = '{"b":1,"2":false,"a":true,"\\u0032":null,"c":3}';
    const input = "[" + [row(8), row(9), changed, row(10), row(11)].join(",") + "]";
    const records = JSON.parse(input);
    for (const [index, value] of [
        [0, 8],
        [1, 9],
        [3, 10],
        [4, 11],
    ]) {
        const record = records[index];
        expect(Object.getPrototypeOf(record)).toBe(Object.prototype);
        expect(Object.keys(record)).toEqual(["2", "4294967294", "b", "a", "4294967295", "-0", "__proto__"]);
        expect(record[2]).toBe(value);
        expect(record.b).toBe(value);
        expect(record[4294967294]).toBe(3);
        expect(record["4294967295"]).toBe(4);
        expect(record["-0"]).toBe(5);
        expect(record.__proto__).toBe(7);
    }
    expect(records[2]).toEqual({ 2: null, b: 1, a: true, c: 3 });
});

test("nested records can share predicted keys without changing an outer record", () => {
    function record(depth, different) {
        let text = '"leaf"';
        let expected = "leaf";
        for (let i = 0; i < depth; ++i) {
            if (different && i % 3 === 1) {
                text = '{"value":' + text + ',"0":2,"flag":false}';
                expected = { value: expected, 0: 2, flag: false };
            } else {
                text = '{"value":' + text + ',"1":0,"1":' + i + ',"end":true}';
                expected = { value: expected, 1: i, end: true };
            }
        }
        return { text, expected };
    }

    const a = record(36, false);
    const b = record(35, true);
    const input = "[" + [a.text, a.text, b.text, a.text].join(",") + "]";
    expect(() => JSON.parse(input.slice(0, -10))).toThrow(SyntaxError);
    expect(JSON.parse(input)).toEqual([a.expected, a.expected, b.expected, a.expected]);
});

test("parsed strings keep their contents across property access and conversion", () => {
    for (const unit of ["a", "é", "水", "\ud800"]) {
        for (const length of [1, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 32, 33, 47, 48, 49, 63, 64, 65, 127, 128, 129]) {
            const prefix = unit.repeat(length - 1);
            const string = prefix + "x";
            const other = prefix + "y";
            const text = JSON.stringify([string, other]);
            const [a, b] = JSON.parse(text);
            const [c] = JSON.parse(text);
            expect(a).toBe(string);
            expect(a).toBe(c);
            expect(a === b).toBeFalse();
            expect(a[0]).toBe(string[0]);
            expect(a.charCodeAt(length - 1)).toBe(120);
            expect(a.slice(0, -1)).toBe(prefix);
            expect(JSON.stringify([a, b])).toBe(text);

            // Turning a parsed string into a property key can change how its contents are stored.
            const object = { [a]: b, [b]: c };
            expect(object[c]).toBe(other);
            expect(object[other]).toBe(string);
            expect(a).toBe(c);
            expect(Object.keys(object)).toEqual([string, other]);
        }
    }
});

test("large objects preserve index spelling and the order of the first occurrence of each name", () => {
    const indices = Array.from({ length: 270 }, (_, index) => '"' + index + '":' + index);
    const names = Array.from({ length: 270 }, (_, index) => '"key' + index + '":' + index);
    const suffix =
        '"\\u0032":false,"key1":"last","__proto__":42,"4294967294":4,"-0":5,"01":6,' +
        '"1.0":7,"10e0":8,"4294967295":9,"4294967296":10,"10000000000":11,"":12';
    const expectedKeys = [
        ...indices.map((_, index) => String(index)),
        "4294967294",
        ...names.map((_, index) => "key" + index),
        "__proto__",
        "-0",
        "01",
        "1.0",
        "10e0",
        "4294967295",
        "4294967296",
        "10000000000",
        "",
    ];

    for (const prefix of ["", '"key0":"☃",']) {
        const object = JSON.parse("{" + prefix + indices.join(",") + "," + names.join(",") + "," + suffix + "}");
        expect(Object.getPrototypeOf(object)).toBe(Object.prototype);
        expect(Object.keys(object)).toEqual(expectedKeys);
        expect(object[2]).toBeFalse();
        expect(object[269]).toBe(269);
        expect(object.key0).toBe(0);
        expect(object.key1).toBe("last");
        expect(object.__proto__).toBe(42);
        expect(object["4294967294"]).toBe(4);
        expect(object["4294967295"]).toBe(9);
        expect(object["4294967296"]).toBe(10);
        expect(object["01"]).toBe(6);
        expect(object[""]).toBe(12);
        expect(Object.getOwnPropertyDescriptor(object, "key269")).toEqual({
            value: 269,
            enumerable: true,
            configurable: true,
            writable: true,
        });
        delete object.key0;
        object.key0 = 5;
        expect(Object.keys(object).at(-1)).toBe("key0");
    }
});

test("large objects with consecutive, shuffled and repeated indices", () => {
    const indices = Array.from({ length: 513 }, (_, i) => '"' + i + '":' + i);
    const shuffled = indices.map((_, i) => indices[(i * 37) % indices.length]);
    for (const keys of [indices, shuffled]) {
        const object = JSON.parse("{" + keys.join(",") + "}");
        expect(Array.isArray(object)).toBeFalse();
        expect(Object.keys(object)).toEqual(indices.map((_, i) => String(i)));
        for (let i = 0; i < indices.length; ++i) expect(object[i]).toBe(i);
    }

    shuffled[shuffled.indexOf(indices[42])] = '"1":"before"';
    shuffled.push('"1":"last"');
    const object = JSON.parse("{" + shuffled.join(",") + "}");
    expect(object[1]).toBe("last");
    expect(Object.hasOwn(object, "42")).toBeFalse();
    expect(object[512]).toBe(512);
});

test("large objects with the same keys remain independent", () => {
    const names = Array.from({ length: 513 }, (_, i) => '"name' + i + '":' + i);
    const text = "{" + names.join(",") + ',"\\u006eame1":false,"é":3,"☃":4}';
    const [first, second] = JSON.parse("[" + text + "," + text + "]");
    expect(first.name1).toBeFalse();
    expect(first.name512).toBe(512);
    expect(Object.keys(first)).toHaveLength(515);
    delete first.name1;
    first.name1 = "new";
    Object.defineProperty(first, "é", { value: 5, enumerable: false });
    expect(Object.keys(first).at(-1)).toBe("name1");
    expect(Object.keys(second)[1]).toBe("name1");
    expect(Object.keys(second).slice(-2)).toEqual(["é", "☃"]);
    expect(second.name1).toBeFalse();
    expect(second.é).toBe(3);
});

test("many occurrences of a few property names", () => {
    const object = JSON.parse("{" + '"name":false,"x":1,'.repeat(512) + '"name":true}');
    expect(object).toEqual({ name: true, x: 1 });
    expect(Object.keys(object)).toEqual(["name", "x"]);
});

test("short names and escaped indices in UTF-16 JSON text", () => {
    const row = '{"a":1,"abcdefg":2,"1":3,"\\u0031":4,"02":5,"é":6,"a\\u2603":7,"a☃":8}';
    const rows = JSON.parse("[" + (row + ",").repeat(10) + '{"0":"☃","\\u0030":9,"\\u0000":10}]');
    for (const object of rows.slice(0, -1)) {
        expect(Object.keys(object)).toEqual(["1", "a", "abcdefg", "02", "é", "a☃"]);
        expect(object[1]).toBe(4);
        expect(object["a☃"]).toBe(8);
        expect(object["02"]).toBe(5);
    }
    expect(rows.at(-1)).toEqual({ 0: 9, "\0": 10 });
});

test("short ASCII keys and values ignore the bytes after their closing quote", () => {
    for (let length = 1; length <= 8; ++length) {
        const name = "k".repeat(length);
        const value = "v".repeat(length);
        for (const suffix of ["é", "Ā", "😀"]) {
            const text = '{"' + name + '":"' + value + '","' + suffix + '":"' + name + '"}';
            const object = JSON.parse(text);
            expect(Object.keys(object)).toEqual([name, suffix]);
            expect(object[name]).toBe(value);
            expect(object[suffix]).toBe(name);
            expect(JSON.stringify(object)).toBe(text);
            expect(JSON.parse('["' + value + '","' + suffix + '"]')).toEqual([value, suffix]);
        }
    }
});

test("long significands and decimal exponents are rounded once", () => {
    const literals = [
        "-0.0e+15",
        "-1e-99999999999999999999",
        "0e+99999999999999999999",
        "1.25E+000000012",
        "9007199254740991e-22",
        "9007199254740992e+22",
        "9007199254740993e-1",
        "-9007199254740995e-1",
        "9007199254740992e23",
        "9999999999999999999",
        "18446744073709551616",
        "1.00000000000000011102230246251565404236316680908203125",
        "2.2250738585072014e-308",
        "1" + "0".repeat(200) + "e-200",
        "-0." + "0".repeat(200) + "1e+201",
    ];
    for (const prefix of ["", "☃"]) {
        const input = '["' + prefix + '",' + literals.join(",") + "]";
        const parsed = JSON.parse(input);
        for (let i = 0; i < literals.length; ++i) {
            expect(Object.is(parsed[i + 1], Number(literals[i]))).toBeTrue();
        }
    }
});
