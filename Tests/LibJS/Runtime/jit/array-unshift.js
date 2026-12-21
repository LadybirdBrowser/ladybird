// Compiled code unshifts one item onto simple packed arrays for
// Array.prototype.unshift without a native frame, with the same function
// the builtin uses, and calls the builtin for everything else.

function compiled(source, warmUp) {
    const f = new Function("array", "item", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const warmUp = i => [[1, 2, i], i];

test("compiled unshift moves the elements", () => {
    const unshift = compiled("return array.unshift(item);", warmUp);
    const array = [1, 2, 3];
    expect(unshift(array, 0)).toBe(4);
    expect(array).toEqual([0, 1, 2, 3]);
    const long = [];
    for (let i = 0; i < 100; ++i) long.push(i);
    for (let i = 0; i < 100; ++i) expect(unshift(long, -i)).toBe(101 + i);
    expect(long[0]).toBe(-99);
    expect(long[199]).toBe(99);
    expect(unshift([], "only")).toBe(1);
    if (!jit.forcesExits) expect(jit.exitCount(unshift)).toBe(0);
});

test("compiled unshift of the array itself and during iteration", () => {
    const unshift = compiled("return array.unshift(item);", warmUp);
    const array = [1, 2];
    expect(unshift(array, array)).toBe(3);
    expect(array[0]).toBe(array);
    expect(array.slice(1)).toEqual([1, 2]);
    const iterated = [1, 2, 3];
    const seen = [];
    for (const value of iterated) {
        seen.push(value);
        if (seen.length <= 2) unshift(iterated, value * 10);
    }
    // The iterator reads indices 0 to length - 1, so each unshift makes it
    // read the element it read last again.
    expect(seen).toEqual([1, 1, 1, 2, 3]);
    expect(iterated).toEqual([10, 10, 1, 2, 3]);
    const pair = [4, 5];
    const iterator = pair[Symbol.iterator]();
    expect(iterator.next().value).toBe(4);
    expect(unshift(pair, 3)).toBe(3);
    expect(iterator.next().value).toBe(4);
    expect(iterator.next().value).toBe(5);
    expect(iterator.next().done).toBeTrue();
});

test("compiled unshift throws for arrays it cannot change", () => {
    const unshift = compiled("return array.unshift(item);", warmUp);
    const frozen = Object.freeze([1, 2]);
    expect(() => unshift(frozen, 0)).toThrow(TypeError);
    expect(frozen).toEqual([1, 2]);
    const fixedLength = [1, 2];
    Object.defineProperty(fixedLength, "length", { writable: false });
    expect(() => unshift(fixedLength, 0)).toThrow(TypeError);
    const sealed = Object.seal([1, 2]);
    expect(() => unshift(sealed, 0)).toThrow(TypeError);
});

test("compiled unshift calls setters and fills holes like the builtin", () => {
    const unshift = compiled("return array.unshift(item);", warmUp);
    const values = [];
    Object.defineProperty(Array.prototype, 2, {
        set(value) {
            values.push(value);
        },
        configurable: true,
    });
    try {
        const array = [1, 2];
        expect(unshift(array, 0)).toBe(3);
        expect(values).toEqual([2]);
    } finally {
        delete Array.prototype[2];
    }
    const holey = [1, , 3];
    expect(unshift(holey, 0)).toBe(4);
    expect(2 in holey).toBeFalse();
    expect(holey[3]).toBe(3);
});

test("compiled unshift works on other receivers, argument counts and callees", () => {
    const unshift = compiled("return array.unshift(item);", warmUp);
    const arrayLike = { length: 1, 0: "a" };
    expect(Array.prototype.unshift.call(arrayLike, "b")).toBe(2);
    expect(unshift(new Proxy([1], {}), 0)).toBe(2);
    expect(unshift({ unshift: item => item * 2 }, 21)).toBe(42);
    const many = compiled("return array.unshift(item, item, item);", warmUp);
    const array = [1];
    expect(many(array, 0)).toBe(4);
    expect(array).toEqual([0, 0, 0, 1]);
    const none = compiled("return array.unshift();", warmUp);
    expect(none([1, 2])).toBe(2);
    const original = Array.prototype.unshift;
    Array.prototype.unshift = item => "replaced " + item;
    try {
        expect(unshift([1], 2)).toBe("replaced 2");
    } finally {
        Array.prototype.unshift = original;
    }
});
