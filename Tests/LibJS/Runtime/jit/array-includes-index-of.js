// Compiled code searches simple arrays for Array.prototype.includes
// and indexOf without a native frame, with the same functions the builtins
// use, and calls the builtins for everything else.

function compiled(source, warmUp) {
    const f = new Function("array", "value", "from", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const warmUp = i => [[1, 2, 3], i, i - 5];

test("compiled includes and indexOf compare like the builtins", () => {
    const includes = compiled("return array.includes(value);", warmUp);
    const indexOf = compiled("return array.indexOf(value);", warmUp);
    const object = {};
    const array = [1, -0, NaN, "ab", object, undefined, null, 3n];
    const values = [1, 0, -0, NaN, "a" + "b", object, {}, undefined, null, 3n, "1", true];
    for (const value of values) {
        expect(includes(array, value)).toBe(Array.prototype.includes.call(array, value));
        expect(indexOf(array, value)).toBe(Array.prototype.indexOf.call(array, value));
    }
    expect(includes(array, NaN)).toBeTrue();
    expect(indexOf(array, NaN)).toBe(-1);
    expect(indexOf(array, 0)).toBe(1);
    expect(indexOf(array, 3n)).toBe(7);
    if (!jit.forcesExits) {
        expect(jit.exitCount(includes)).toBe(0);
        expect(jit.exitCount(indexOf)).toBe(0);
    }
});

test("compiled includes and indexOf start where fromIndex says", () => {
    const includes = compiled("return array.includes(value, from);", warmUp);
    const indexOf = compiled("return array.indexOf(value, from);", warmUp);
    const array = [5, 6, 5, 6];
    for (let from = -6; from < 6; ++from) {
        expect(includes(array, 5, from)).toBe([5, 6, 5, 6].includes(5, from));
        expect(indexOf(array, 5, from)).toBe([5, 6, 5, 6].indexOf(5, from));
    }

    const holes = new Array(100);
    expect(includes(holes, undefined, 99)).toBeTrue();
    expect(includes(holes, undefined, 100)).toBeFalse();

    expect(indexOf(array, 6, 2 ** 31 - 1)).toBe(-1);
    expect(indexOf(array, 5, -(2 ** 31))).toBe(0);
    expect(indexOf(array, 6, 1.5)).toBe(1);
    expect(includes(array, 5, Infinity)).toBeFalse();
    expect(indexOf(array, 5, -Infinity)).toBe(0);
    expect(indexOf([], 5, -1)).toBe(-1);
});

test("compiled includes and indexOf read holes through the prototype chain", () => {
    const includes = compiled("return array.includes(value);", warmUp);
    const indexOf = compiled("return array.indexOf(value);", warmUp);
    expect(includes([1, , 3], undefined)).toBeTrue();
    expect(indexOf([1, , 3], undefined)).toBe(-1);
    Array.prototype[1] = "inherited";
    try {
        expect(includes([1, , 3], "inherited")).toBeTrue();
        expect(indexOf([1, , 3], "inherited")).toBe(1);
    } finally {
        delete Array.prototype[1];
    }
});

test("compiled includes and indexOf call getters of elements", () => {
    const includes = compiled("return array.includes(value);", warmUp);
    const indexOf = compiled("return array.indexOf(value);", warmUp);
    const array = [1, 2, 3];
    let calls = 0;
    Object.defineProperty(array, 1, {
        get() {
            ++calls;
            return "got";
        },
    });
    expect(includes(array, "got")).toBeTrue();
    expect(indexOf(array, "got")).toBe(1);
    expect(calls).toBe(2);
});

test("compiled includes and indexOf take the length before they convert fromIndex", () => {
    const includes = compiled("return array.includes(value, from);", warmUp);
    const indexOf = compiled("return array.indexOf(value, from);", warmUp);
    const array = [1, 2];
    const from = {
        valueOf() {
            array.push(3);
            return 0;
        },
    };
    expect(indexOf(array, 3, from)).toBe(-1);
    expect(includes(array, 3, from)).toBeTrue();
    expect(array).toHaveLength(4);
});

test("compiled includes and indexOf work on other receivers and callees", () => {
    const includes = compiled("return array.includes(value);", warmUp);
    const indexOf = compiled("return array.indexOf(value);", warmUp);
    expect(includes("abc", "b")).toBeTrue();
    expect(indexOf("abc", "c")).toBe(2);
    expect(includes(new Int8Array([4, 5]), 5)).toBeTrue();
    expect(indexOf(new Int8Array([4, 5]), 5)).toBe(1);
    expect(includes(new Proxy([1, 2], {}), 2)).toBeTrue();
    expect(indexOf(new Proxy([1, 2], {}), 2)).toBe(1);
    expect(includes({ includes: value => value * 2 }, 21)).toBe(42);
    const call = compiled("return Array.prototype.indexOf.call(array, value);", warmUp);
    expect(call({ length: 2, 0: "a", 1: "b" }, "b")).toBe(1);
    expect(() => call(null, 0)).toThrowWithMessage(TypeError, "ToObject on null or undefined");
});

test("compiled includes and indexOf call replaced builtins", () => {
    const includes = compiled("return array.includes(value);", warmUp);
    const indexOf = compiled("return array.indexOf(value);", warmUp);
    const originalIncludes = Array.prototype.includes;
    const originalIndexOf = Array.prototype.indexOf;
    Array.prototype.includes = value => "includes " + value;
    Array.prototype.indexOf = value => "indexOf " + value;
    try {
        expect(includes([1], 1)).toBe("includes 1");
        expect(indexOf([1], 1)).toBe("indexOf 1");
    } finally {
        Array.prototype.includes = originalIncludes;
        Array.prototype.indexOf = originalIndexOf;
    }
    expect(includes([1], 1)).toBeTrue();
    expect(indexOf([1], 1)).toBe(0);
});
