test("normal mode", () => {
    expect(() => {
        NaN = 5; // NaN is a non-writable global variable
    }).not.toThrow();
});

test("strict mode", () => {
    expect(() => {
        "use strict";
        NaN = 5; // NaN is a non-writable global variable
    }).toThrowWithMessage(TypeError, "Cannot write to non-writable property 'NaN'");
});

test("strict writes to a dynamically resolved non-writable global name the property", () => {
    Object.defineProperty(globalThis, "readOnlyGlobal", { value: 1, configurable: true });
    try {
        const assign = new Function('"use strict"; readOnlyGlobal = 2;');
        expect(assign).toThrowWithMessage(TypeError, "Cannot write to non-writable property 'readOnlyGlobal'");
    } finally {
        delete globalThis.readOnlyGlobal;
    }
});
