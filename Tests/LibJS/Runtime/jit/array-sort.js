// Array.prototype.sort without a comparator sorts simple packed arrays of
// strings in place. Compiled code calls the builtin, whose results must be
// those of the steps for every array.

function compiled(source, warmUp) {
    const f = new Function("array", "comparator", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const warmUp = i => [["b", "a", String(i)], undefined];

test("compiled sort orders primitives by their strings", () => {
    const sort = compiled("return array.sort();", warmUp);
    expect(sort(["pear", "Fig", "fig", "", "\u00e9", "\ud83d\ude00", "\uffff"])).toEqual([
        "",
        "Fig",
        "fig",
        "pear",
        "\u00e9",
        "\ud83d\ude00",
        "\uffff",
    ]);
    // Strings compare by code units, so a surrogate pair sorts before U+FF5E.
    const codeUnitOrder = sort(["\uFF5E", "\u{1F600}", "\uD800", "a", ""]);
    expect(codeUnitOrder.map(string => string.codePointAt(0))).toEqual([undefined, 97, 55296, 128512, 65374]);
    expect(sort(["b", "a"])).toEqual(["a", "b"]);
    expect(sort([10, 9, 1, -1, 2.5])).toEqual([-1, 1, 10, 2.5, 9]);
    expect(sort([undefined, "b", null, true, 3n, undefined])).toEqual([3n, "b", null, true, undefined, undefined]);
    const array = ["c", "a", "b"];
    expect(sort(array)).toBe(array);
    if (!jit.forcesExits) expect(jit.exitCount(sort)).toBe(0);
});

test("compiled sort is stable", () => {
    const sort = compiled("return array.sort();", warmUp);
    const first = "a" + "b";
    const second = "ab";
    const array = ["b", first, "a", second];
    sort(array);
    expect(array).toEqual(["a", "ab", "ab", "b"]);
});

test("compiled sort converts objects and calls comparators", () => {
    const sort = compiled("return array.sort();", warmUp);
    const sortWith = compiled("return array.sort(comparator);", warmUp);
    let conversions = 0;
    const object = {
        toString() {
            ++conversions;
            return "b";
        },
    };
    expect(sort([object, "c", "a"])).toEqual(["a", object, "c"]);
    expect(conversions).toBeGreaterThan(0);
    expect(sortWith([3, 1, 2], (a, b) => b - a)).toEqual([3, 2, 1]);
    expect(() => sortWith([1, 2], 1)).toThrow(TypeError);
    expect(() => sort([Symbol(), "a"])).toThrow(TypeError);
});

test("compiled sort reads holes and getters and throws for frozen arrays", () => {
    const sort = compiled("return array.sort();", warmUp);
    const holey = ["b", , "a"];
    sort(holey);
    expect(holey).toEqual(["a", "b", ,]);
    expect(2 in holey).toBeFalse();
    const withGetter = ["b", "a"];
    Object.defineProperty(withGetter, 0, { get: () => "z", configurable: true });
    expect(() => sort(withGetter)).toThrow(TypeError);
    expect(() => sort(Object.freeze(["b", "a"]))).toThrow(TypeError);
    expect(sort(Object.freeze(["a"]))).toEqual(["a"]);
});

test("compiled sort works on other receivers and callees", () => {
    const sort = compiled("return array.sort();", warmUp);
    expect(Array.prototype.sort.call({ length: 2, 0: "b", 1: "a" })).toEqual({ length: 2, 0: "a", 1: "b" });
    expect(Array.from(sort(new Int8Array([3, -1, 2])))).toEqual([-1, 2, 3]);
    expect(sort(new Proxy(["b", "a"], {}))[0]).toBe("a");
    expect(sort({ sort: () => "own" })).toBe("own");
    const original = Array.prototype.sort;
    Array.prototype.sort = () => "replaced";
    try {
        expect(sort([2, 1])).toBe("replaced");
    } finally {
        Array.prototype.sort = original;
    }
});
