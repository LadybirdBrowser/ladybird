test("basic functionality", () => {
    expect(String.fromCharCode).toHaveLength(1);

    expect(String.fromCharCode()).toBe("");
    expect(String.fromCharCode(0)).toBe("\u0000");
    expect(String.fromCharCode(false)).toBe("\u0000");
    expect(String.fromCharCode(null)).toBe("\u0000");
    expect(String.fromCharCode(undefined)).toBe("\u0000");
    expect(String.fromCharCode(1)).toBe("\u0001");
    expect(String.fromCharCode(true)).toBe("\u0001");
    expect(String.fromCharCode(-1)).toBe("\uffff");
    expect(String.fromCharCode(0xffff)).toBe("\uffff");
    expect(String.fromCharCode(0x123ffff)).toBe("\uffff");
    expect(String.fromCharCode(65)).toBe("A");
    expect(String.fromCharCode(65, 66, 67)).toBe("ABC");
    expect(String.fromCharCode(228, 246, 252)).toBe("äöü");
});

test("Latin-1 strings and wide suffixes preserve every code unit", () => {
    for (const length of [7, 8, 15, 16, 31, 32, 33]) {
        const bytes = Array(length - 2).fill(0xe9);
        bytes.push(0xff, 0);
        const expected = "é".repeat(length - 2) + "ÿ\0";
        const string = String.fromCharCode(...bytes);
        expect(string).toBe(expected);
        expect(new Map([[string, length]]).get(expected)).toBe(length);
        expect(String.fromCharCode(...bytes, 0xd800)).toBe(expected + "\ud800");
    }
});
