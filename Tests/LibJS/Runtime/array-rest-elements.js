function restAfterOne(iterable) {
    const [first, ...rest] = iterable;
    return [first, rest];
}

test("packed arrays", () => {
    expect(restAfterOne([1, 2, 3])).toEqual([1, [2, 3]]);
    expect(restAfterOne([1])).toEqual([1, []]);
    const [...copy] = [1, 2, 3];
    expect(copy).toEqual([1, 2, 3]);
});

test("the rest is a new array", () => {
    const array = [1, 2, 3];
    const [, rest] = restAfterOne(array);
    rest.push(4);
    rest[0] = "changed";
    expect(array).toEqual([1, 2, 3]);
    expect(rest).toEqual(["changed", 3, 4]);
    array.push(5);
    expect(rest).toHaveLength(3);
    expect(Object.getPrototypeOf(rest)).toBe(Array.prototype);
});

test("the rest of a frozen array can be changed", () => {
    const [, rest] = restAfterOne(Object.freeze([1, 2, 3]));
    expect(Object.getOwnPropertyDescriptor(rest, 0)).toEqual({
        value: 2,
        writable: true,
        enumerable: true,
        configurable: true,
    });
    rest.push(4);
    expect(rest).toEqual([2, 3, 4]);
});

test("holes become elements", () => {
    const [, rest] = restAfterOne([1, , 3]);
    expect(rest).toEqual([undefined, 3]);
    expect(0 in rest).toBeTrue();
    Array.prototype[1] = "inherited";
    try {
        expect(restAfterOne([1, , 3])[1]).toEqual(["inherited", 3]);
    } finally {
        delete Array.prototype[1];
    }
});

test("accessors are called", () => {
    const array = [1, 2, 3];
    Object.defineProperty(array, 1, { get: () => "from getter" });
    expect(restAfterOne(array)[1]).toEqual(["from getter", 3]);
});

test("an array that changes before its rest is taken", () => {
    const shrinking = [undefined, 2, 3];
    const [first = (shrinking.length = 0), ...none] = shrinking;
    expect(first).toBe(0);
    expect(none).toEqual([]);

    const growing = [undefined, 2];
    const [second = growing.push(3), ...rest] = growing;
    expect(second).toBe(3);
    expect(rest).toEqual([2, 3]);
});

test("other iterables", () => {
    expect(restAfterOne(new Set([1, 2, 3]))).toEqual([1, [2, 3]]);
    expect(restAfterOne(new Proxy([1, 2, 3], {}))).toEqual([1, [2, 3]]);
    expect(restAfterOne(new Uint8Array([1, 2, 3]))).toEqual([1, [2, 3]]);
});
