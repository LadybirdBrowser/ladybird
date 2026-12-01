const HEADER = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
const FUNCTION_TYPE = [0x60, 0, 0];
const ONE_FUNCTION_TYPE = section(1, [1, ...FUNCTION_TYPE]);

function uleb(value) {
    const bytes = [];
    do {
        const byte = value % 128;
        value = Math.floor(value / 128);
        bytes.push(value ? byte | 0x80 : byte);
    } while (value);
    return bytes;
}

function repeated(count, entry) {
    const bytes = new Uint8Array(count * entry.length);
    if (count === 0) return bytes;
    bytes.set(entry, 0);
    for (let filled = entry.length; filled < bytes.length; ) {
        const length = Math.min(filled, bytes.length - filled);
        bytes.copyWithin(filled, 0, length);
        filled += length;
    }
    return bytes;
}

function concatenated(...parts) {
    const bytes = new Uint8Array(parts.reduce((length, part) => length + part.length, 0));
    let offset = 0;
    for (const part of parts) {
        bytes.set(part, offset);
        offset += part.length;
    }
    return bytes;
}

function section(id, ...contents) {
    const body = concatenated(...contents);
    return concatenated([id], uleb(body.length), body);
}

function vectorSection(id, count, entry) {
    return section(id, uleb(count), repeated(count, entry));
}

function moduleOf(...sections) {
    return concatenated(HEADER, ...sections);
}

function expectLimit(limit, moduleWithCount) {
    validateWebAssemblyModule(moduleWithCount(limit));
    expect(() => validateWebAssemblyModule(moduleWithCount(limit + 1))).toThrow(SyntaxError);
}

test("a module has at most 1000000 recursion groups", () => {
    expectLimit(1000000, count => moduleOf(vectorSection(1, count, FUNCTION_TYPE)));
});

test("a recursion group has at most 1000000 types", () => {
    expectLimit(1000000, count => moduleOf(section(1, [1, 0x4e], uleb(count), repeated(count, FUNCTION_TYPE))));
});

test("a module has at most 1000000 types", () => {
    const moduleWithGroups = (...groups) =>
        moduleOf(
            section(
                1,
                [groups.length],
                ...groups.flatMap(count => [[0x4e], uleb(count), repeated(count, FUNCTION_TYPE)])
            )
        );
    validateWebAssemblyModule(moduleWithGroups(999999, 1));
    expect(() => validateWebAssemblyModule(moduleWithGroups(999999, 2))).toThrow(SyntaxError);
});

test("a module has at most 1000000 imports", () => {
    expectLimit(1000000, count => moduleOf(ONE_FUNCTION_TYPE, vectorSection(2, count, [0, 0, 0x00, 0])));
});

test("a module defines at most 1000000 functions", () => {
    expectLimit(1000000, count =>
        moduleOf(ONE_FUNCTION_TYPE, vectorSection(3, count, [0]), vectorSection(10, count, [2, 0, 0x0b]))
    );
});

test("a module has at most 100000 tables", () => {
    const table = [0x70, 0, 0];
    const moduleWithTables = (imported, defined) =>
        moduleOf(vectorSection(2, imported, [0, 0, 0x01, ...table]), vectorSection(4, defined, table));
    validateWebAssemblyModule(moduleWithTables(0, 100000));
    validateWebAssemblyModule(moduleWithTables(100000, 0));
    validateWebAssemblyModule(moduleWithTables(1, 99999));
    expect(() => validateWebAssemblyModule(moduleWithTables(0, 100001))).toThrow(SyntaxError);
    expect(() => validateWebAssemblyModule(moduleWithTables(100001, 0))).toThrow(SyntaxError);
    expect(() => validateWebAssemblyModule(moduleWithTables(1, 100000))).toThrow(SyntaxError);
});

test("a module has at most 100 memories", () => {
    const memory = [0, 0];
    const moduleWithMemories = (imported, defined) =>
        moduleOf(vectorSection(2, imported, [0, 0, 0x02, ...memory]), vectorSection(5, defined, memory));
    validateWebAssemblyModule(moduleWithMemories(0, 100));
    validateWebAssemblyModule(moduleWithMemories(100, 0));
    validateWebAssemblyModule(moduleWithMemories(1, 99));
    expect(() => validateWebAssemblyModule(moduleWithMemories(0, 101))).toThrow(SyntaxError);
    expect(() => validateWebAssemblyModule(moduleWithMemories(101, 0))).toThrow(SyntaxError);
    expect(() => validateWebAssemblyModule(moduleWithMemories(1, 100))).toThrow(SyntaxError);
});

test("a module defines at most 1000000 tags", () => {
    expectLimit(1000000, count => moduleOf(ONE_FUNCTION_TYPE, vectorSection(13, count, [0, 0])));
});

test("a module defines at most 1000000 globals", () => {
    expectLimit(1000000, count => moduleOf(vectorSection(6, count, [0x7f, 0, 0x41, 0, 0x0b])));
});

test("a module has at most 1000000 exports", () => {
    const moduleWithExports = count => {
        const exports = repeated(count, [4, 0x30, 0x30, 0x30, 0x30, 0x03, 0]);
        for (let index = 0; index < count; ++index) {
            for (let digit = 0; digit < 4; ++digit) exports[index * 7 + 1 + digit] += (index >> (digit * 6)) & 0x3f;
        }
        return moduleOf(vectorSection(6, 1, [0x7f, 0, 0x41, 0, 0x0b]), section(7, uleb(count), exports));
    };
    expectLimit(1000000, moduleWithExports);
});

test("a module has at most 10000000 element segments", () => {
    const moduleWithSegments = count => moduleOf(section(9, uleb(count), new Uint8Array(count)));
    expect(() => validateWebAssemblyModule(moduleWithSegments(10000001))).toThrowWithMessage(
        SyntaxError,
        "too many element segments"
    );
});

test("an element segment has at most 10000000 entries", () => {
    expectLimit(10000000, count =>
        moduleOf(
            ONE_FUNCTION_TYPE,
            vectorSection(3, 1, [0]),
            section(9, [1, 1, 0], uleb(count), repeated(count, [0])),
            vectorSection(10, 1, [2, 0, 0x0b])
        )
    );
});

test("a module has at most 100000 data segments", () => {
    expectLimit(100000, count => moduleOf(vectorSection(11, count, [1, 0])));
});

test("array.new_fixed has at most 10000 operands", () => {
    const arrayType = section(1, [2, 0x5e, 0x7f, 0, ...FUNCTION_TYPE]);
    const arrayOf = count => concatenated(repeated(count, [0x41, 0]), [0xfb, 0x08, 0], uleb(count));
    expectLimit(10000, count => {
        const body = concatenated([0], arrayOf(count), [0x1a, 0x0b]);
        return moduleOf(arrayType, vectorSection(3, 1, [1]), section(10, [1], uleb(body.length), body));
    });
    expectLimit(10000, count => moduleOf(arrayType, section(6, [1, 0x64, 0, 0], arrayOf(count), [0x0b])));
});
