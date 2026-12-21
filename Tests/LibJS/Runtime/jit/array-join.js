// Compiled code joins simple packed arrays of strings, numbers, booleans,
// undefined and null for Array.prototype.join without a native frame, with
// the same function the builtin uses, and calls the builtin for everything
// else.

function compiled(source, warmUp) {
    const f = new Function("array", "separator", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const warmUp = i => [[1, "a", i], "-"];

test("compiled join converts primitives like the builtin", () => {
    const join = compiled("return array.join();", warmUp);
    const joinWith = compiled("return array.join(separator);", warmUp);
    const arrays = [
        [],
        ["a"],
        ["a", "b" + "c", "\u00e9"],
        [0, -0, 1.25, NaN, Infinity, -1e-7, 1e21],
        [true, false, undefined, null, ""],
    ];
    for (const array of arrays) {
        expect(join(array)).toBe(Array.prototype.join.call(array));
        for (const separator of [undefined, "", "--", "\ud83d\ude00"])
            expect(joinWith(array, separator)).toBe(Array.prototype.join.call(array, separator));
    }
    if (!jit.forcesExits) {
        expect(jit.exitCount(join)).toBe(0);
        expect(jit.exitCount(joinWith)).toBe(0);
    }
});

test("compiled join converts objects, big ints and other separators", () => {
    const joinWith = compiled("return array.join(separator);", warmUp);
    let conversions = 0;
    const object = {
        toString() {
            ++conversions;
            return "object";
        },
    };
    expect(joinWith([object, 1n, [2, [3]]], "/")).toBe("object/1/2,3");
    expect(joinWith([1, 2], 0)).toBe("102");
    expect(joinWith([1, 2], null)).toBe("1null2");
    expect(joinWith([1, 2], { toString: () => "+" })).toBe("1+2");
    expect(conversions).toBe(1);
    expect(() => joinWith([Symbol()], "")).toThrowWithMessage(TypeError, "Cannot convert symbol to string");
});

test("compiled join gives the empty string for an array whose join runs", () => {
    const join = compiled("return array.join();", warmUp);
    const array = ["a"];
    array.push({ toString: () => "[" + join(array) + "]" });
    expect(join(array)).toBe("a,[]");
    const cyclic = [1];
    cyclic.push(cyclic);
    expect(join(cyclic)).toBe("1,");
});

test("compiled join reads holes through the prototype chain and calls getters", () => {
    const join = compiled("return array.join();", warmUp);
    expect(join([1, , 3])).toBe("1,,3");
    Array.prototype[1] = "inherited";
    try {
        expect(join([1, , 3])).toBe("1,inherited,3");
    } finally {
        delete Array.prototype[1];
    }
    const array = [1, 2];
    Object.defineProperty(array, 0, { get: () => "got" });
    expect(join(array)).toBe("got,2");
});

test("compiled join works on other receivers and callees", () => {
    const joinWith = compiled("return array.join(separator);", warmUp);
    expect(joinWith(new Int8Array([4, 5]), "+")).toBe("4+5");
    expect(joinWith(new Proxy([1, 2], {}), "+")).toBe("1+2");
    expect(joinWith({ join: separator => separator + "!" }, "x")).toBe("x!");
    const call = compiled("return Array.prototype.join.call(array, separator);", warmUp);
    expect(call({ length: 2, 0: "a", 1: "b" }, "+")).toBe("a+b");
    expect(() => call(null, "")).toThrowWithMessage(TypeError, "ToObject on null or undefined");
});

test("compiled join calls a replaced builtin", () => {
    const join = compiled("return array.join();", warmUp);
    const original = Array.prototype.join;
    Array.prototype.join = () => "replaced";
    try {
        expect(join([1])).toBe("replaced");
    } finally {
        Array.prototype.join = original;
    }
    expect(join([1, 2])).toBe("1,2");
});
