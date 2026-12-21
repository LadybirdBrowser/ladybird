// Compiled code makes the arrays of Array.of on the Array constructor of
// its realm like array literals, and calls the builtin for everything else.

function compiled(source, warmUp) {
    const f = new Function("constructor", "value", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const warmUp = i => [Array, i];

test("compiled Array.of makes arrays of its arguments", () => {
    const none = compiled("return Array.of();", warmUp);
    const one = compiled("return Array.of(value);", warmUp);
    const three = compiled("return Array.of(value, undefined, [value]);", warmUp);
    expect(none()).toEqual([]);
    expect(one(undefined, 7)).toEqual([7]);
    const array = three(undefined, "x");
    expect(array).toEqual(["x", undefined, ["x"]]);
    expect(Object.getPrototypeOf(array)).toBe(Array.prototype);
    expect(1 in array).toBeTrue();
    expect(none()).not.toBe(none());
    for (const f of [none, one, three]) if (!jit.forcesExits) expect(jit.exitCount(f)).toBe(0);
});

test("compiled Array.of warmed up with int32 values takes other kinds later", () => {
    const two = compiled("return Array.of(value, value);", warmUp);
    for (const value of [1.5, -0, NaN, "s", null, undefined, {}, 2 ** 31, 7]) {
        const array = two(undefined, value);
        expect(array).toHaveLength(2);
        expect(Object.is(array[0], value)).toBeTrue();
        expect(Object.is(array[1], value)).toBeTrue();
        expect(1 in array).toBeTrue();
        array.push(0.5);
        array[0] = {};
        expect(array[2]).toBe(0.5);
        expect(Object.is(array[1], value)).toBeTrue();
    }
    const ints = two(undefined, 3);
    ints[1] = 1.25;
    ints[3] = "far";
    expect(ints).toEqual([3, 1.25, undefined, "far"]);
    expect(2 in ints).toBeFalse();
    const of = compiled("return Array.of.call(constructor, value);", warmUp);
    expect(of(Array, 1.5)).toEqual([1.5]);
    class Later extends Array {}
    expect(of(Later, 2)).toBeInstanceOf(Later);
    expect(of(Array, 3)).toEqual([3]);
});

test("compiled Array.of constructs other this values", () => {
    const of = compiled("return Array.of.call(constructor, value, value);", warmUp);
    class Subclass extends Array {}
    const sub = of(Subclass, 1);
    expect(sub).toBeInstanceOf(Subclass);
    expect(sub).toHaveLength(2);
    let made;
    function Constructor(length) {
        made = length;
    }
    const object = of(Constructor, 2);
    expect(made).toBe(2);
    expect(object).toBeInstanceOf(Constructor);
    expect(object[0]).toBe(2);
    expect(object.length).toBe(2);
    expect(of(undefined, 3)).toEqual([3, 3]);
});

test("compiled Array.of calls a replaced builtin", () => {
    const one = compiled("return Array.of(value);", warmUp);
    const original = Array.of;
    Array.of = value => "replaced " + value;
    try {
        expect(one(undefined, 1)).toBe("replaced 1");
    } finally {
        Array.of = original;
    }
    expect(one(undefined, 1)).toEqual([1]);
});
