test("basic functionality", () => {
    const sum = (a, b, c) => a + b + c;
    const a = [1, 2, 3];

    expect(sum(...a)).toBe(6);
    expect(sum(1, ...a)).toBe(4);
    expect(sum(...a, 10)).toBe(6);

    const foo = (a, b, c) => c;

    const o = { bar: [1, 2, 3] };
    expect(foo(...o.bar)).toBe(3);
    expect(foo(..."abc")).toBe("c");
});

test("spreading custom iterable", () => {
    let o = {
        [Symbol.iterator]() {
            return {
                i: 0,
                next() {
                    if (this.i++ === 3) {
                        return { done: true };
                    }
                    return { value: this.i };
                },
            };
        },
    };

    expect(Math.max(...o)).toBe(3);
});

test("spreading non iterable", () => {
    expect(() => {
        [...1];
    }).toThrowWithMessage(TypeError, "1 is not iterable");
});

test("spreading unmapped arguments uses the current length, elements and iterator", () => {
    function makeArguments() {
        "use strict";
        return arguments;
    }

    const args = makeArguments(1, 2, 3);
    expect([0, ...args, 4]).toEqual([0, 1, 2, 3, 4]);
    args[1] = 5;
    args.length = 2;
    expect([...args]).toEqual([1, 5]);
    args.length = 3;
    args[Symbol.iterator] = function* () {
        yield 6;
    };
    expect([...args]).toEqual([6]);

    let reads = 0;
    Object.defineProperty(args, Symbol.iterator, {
        get() {
            ++reads;
            return Array.prototype.values;
        },
    });
    expect([...args]).toEqual([1, 5, 3]);
    expect(reads).toBe(1);

    const withGetter = makeArguments(1, 2);
    Object.defineProperty(withGetter, 1, { get: () => 3 });
    expect([...withGetter]).toEqual([1, 3]);
});

test("spreading unmapped arguments observes changes to the array iterator's next method", () => {
    function copy() {
        "use strict";
        return [...arguments];
    }

    expect(copy(1, 2)).toEqual([1, 2]);
    const prototype = Object.getPrototypeOf([][Symbol.iterator]());
    const original = prototype.next;
    let result;
    try {
        prototype.next = () => ({ done: true });
        result = copy(1, 2);
    } finally {
        prototype.next = original;
    }
    expect(result).toEqual([]);
});

test("call of a function named async with spread arguments", () => {
    const async = (...values) => values;

    expect(async(...[1, 2], 3)).toEqual([1, 2, 3]);
    expect(async(0, ...[1, 2])).toEqual([0, 1, 2]);
    expect(async(0, ...[1], 2, ...[3], 4)).toEqual([0, 1, 2, 3, 4]);
    expect(async(...[1, 2])).toEqual([1, 2]);
    expect(async(...[1, 2]).length).toBe(2);
});
