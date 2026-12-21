// Compiled code reads the elements of arrays for Array.prototype.at
// inline, with what the builtin does for everything else.

function compiled(source, warmUp) {
    const f = new Function("array", "index", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

test("compiled at reads elements and counts negative indices from the end", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    const array = [10, 20, 30, 40];
    for (let index = -6; index < 6; ++index) expect(at(array, index)).toBe(array.at(index));
    expect(at([], 0)).toBeUndefined();
    expect(at([], -1)).toBeUndefined();
    if (!jit.forcesExits) expect(jit.exitCount(at)).toBe(0);
});

test("compiled at warmed up with int32 elements and indices takes other kinds later", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    const doubles = [1.5, 2.5, 3.5];
    const objects = [{}, "s", null];
    const holey = [1, , 3];
    for (let round = 0; round < 3; ++round) {
        expect(at(doubles, 0)).toBe(1.5);
        expect(at(doubles, -1)).toBe(3.5);
        expect(at(objects, 0)).toBe(objects[0]);
        expect(at(objects, -1)).toBeNull();
        expect(at(holey, 1)).toBeUndefined();
        expect(at(holey, -1)).toBe(3);
        expect(at(doubles, 1.5)).toBe(2.5);
        expect(at(doubles, -1.5)).toBe(3.5);
        expect(at(doubles, "1")).toBe(2.5);
        expect(at(doubles, 2 ** 31)).toBeUndefined();
        expect(at(doubles, -(2 ** 31))).toBeUndefined();
        expect(at(new Float64Array([0.25]), 0)).toBe(0.25);
        expect(at("ab", -1)).toBe("b");
        expect(at([1, 2, 3], 1)).toBe(2);
    }
    const packed = [1, 2, 3];
    packed[1] = 2.5;
    expect(at(packed, 1)).toBe(2.5);
    packed[1] = "s";
    expect(at(packed, -2)).toBe("s");
    delete packed[1];
    expect(at(packed, 1)).toBeUndefined();
    expect(at(packed, 2)).toBe(3);
});

test("compiled at reads holes through the prototype chain", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    const array = [1, , 3];
    expect(at(array, 1)).toBeUndefined();
    Array.prototype[1] = "inherited";
    try {
        expect(at(array, 1)).toBe("inherited");
        expect(at(array, -2)).toBe("inherited");
        const empty = [];
        empty.length = 3;
        expect(at(empty, 1)).toBe("inherited");
        expect(at(empty, 3)).toBeUndefined();
    } finally {
        delete Array.prototype[1];
    }
});

test("compiled at calls getters of elements", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    const array = [1, 2, 3];
    let calls = 0;
    Object.defineProperty(array, 0, {
        get() {
            ++calls;
            return "got";
        },
    });
    expect(at(array, -3)).toBe("got");
    expect(calls).toBe(1);
});

test("compiled at converts other indices like the builtin", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    expect(at([1, 2, 3], 1.9)).toBe(2);
    expect(at([1, 2, 3], -0.5)).toBe(1);
    expect(at([1, 2, 3], "2")).toBe(3);
    expect(at([1, 2, 3], NaN)).toBe(1);
    expect(at([1, 2, 3], Infinity)).toBeUndefined();
    const array = [1, 2, 3, 4];
    const index = {
        valueOf() {
            array.length = 1;
            return 2;
        },
    };
    expect(at(array, index)).toBeUndefined();
});

test("compiled at works on other receivers and callees", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    expect(at(new Int8Array([4, 5]), -1)).toBe(5);
    expect(at("abc", 1)).toBe("b");
    expect(at({ at: index => index * 2 }, 21)).toBe(42);
    const call = compiled("return Array.prototype.at.call(array, index);", i => [[1, 2, 3], i - 3]);
    expect(call({ length: 2, 0: "a", 1: "b" }, -1)).toBe("b");
    expect(call("xyz", 0)).toBe("x");
    expect(() => call(null, 0)).toThrowWithMessage(TypeError, "ToObject on null or undefined");
});

test("compiled at calls a replaced builtin", () => {
    const at = compiled("return array.at(index);", i => [[1, 2, 3], i - 3]);
    const original = Array.prototype.at;
    Array.prototype.at = index => "replaced " + index;
    try {
        expect(at([1, 2], 0)).toBe("replaced 0");
    } finally {
        Array.prototype.at = original;
    }
    expect(at([1, 2], 0)).toBe(1);
});
