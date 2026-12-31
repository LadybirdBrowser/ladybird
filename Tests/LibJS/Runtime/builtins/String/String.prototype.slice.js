test("basic functionality", () => {
    expect(String.prototype.slice).toHaveLength(2);

    expect("hello friends".slice()).toBe("hello friends");
    expect("hello friends".slice(1)).toBe("ello friends");
    expect("hello friends".slice(0, 5)).toBe("hello");
    expect("hello friends".slice(13, 6)).toBe("");
    expect("hello friends".slice("", 5)).toBe("hello");
    expect("hello friends".slice(3, 3)).toBe("");
    expect("hello friends".slice(-1, 13)).toBe("s");
    expect("hello friends".slice(0, 50)).toBe("hello friends");
    expect("hello friends".slice(0, "5")).toBe("hello");
    expect("hello friends".slice("6", "13")).toBe("friends");
    expect("hello friends".slice(-7)).toBe("friends");
    expect("hello friends".slice(1000)).toBe("");
    expect("hello friends".slice(-1000)).toBe("hello friends");
});

test("indices outside the signed 32-bit range", () => {
    const string = "hello";
    expect(string.slice(-Infinity, Infinity)).toBe(string);
    expect(string.slice(Infinity)).toBe("");
    expect(string.slice(0, -Infinity)).toBe("");
    expect(string.slice(-(2 ** 32), -1)).toBe("hell");
    expect(string.slice(1, 2 ** 32)).toBe("ello");
    expect(string.slice(2 ** 32, 2 ** 32 + 1)).toBe("");
    expect(string.slice(-(2 ** 31), 2 ** 31 - 1)).toBe(string);
});

test("short slices of a substring of a concatenation", () => {
    const padding = "x".repeat(32);
    const text = padding + "hello" + padding;
    const middle = text.slice(8, -8);
    expect(middle.slice(24, 29)).toBe("hello");
    expect(middle.slice(20, -20).slice(4, 9)).toBe("hello");
    expect(middle.slice(23, 26)).toBe("xhe");
});

test("UTF-16", () => {
    var s = "😀";
    expect(s).toHaveLength(2);
    expect(s.slice()).toBe("😀");
    expect(s.slice(0)).toBe("😀");
    expect(s.slice(1)).toBe("\ude00");
    expect(s.slice(0, 1)).toBe("\ud83d");
    expect(s.slice(0, 2)).toBe("😀");
});

test("slicing across repetitions and concatenations", () => {
    const pattern = "abc雪\udc00\ud800";
    const string = pattern.repeat(1024);
    expect(string.slice(600, 606)).toBe(pattern);
    expect(string.substring(607, 604)).toBe("\udc00\ud800a");
    expect(string.substr(605, 14)).toBe("\ud800" + pattern + pattern + "a");
    expect(getStringExternalMemorySize(string)).toBe(0);
    expect(string.slice(600, 3600)).toBe(pattern.repeat(500));
    expect(string.slice(603, 3603)).toBe((pattern.slice(3) + pattern.slice(0, 3)).repeat(500));

    const left = "hello".repeat(256);
    const right = "world".repeat(256);
    expect(left.concat(right).slice(3, 10)).toBe("lohello");
    expect(left.concat(right).slice(-8)).toBe("rldworld");
    expect(left.concat(right).slice(left.length - 2, left.length + 2)).toBe("lowo");
});
