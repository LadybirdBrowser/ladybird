// The mapping loop of %TypedArray%.from is written in JavaScript; these check what that must not change.

test("the mapper gets the element and its index, and the this value it was given", () => {
    const thisArg = {};
    for (const source of [[5, 6], { 0: 5, 1: 6, length: 2 }, new Set([5, 6]), new Uint8Array([5, 6])]) {
        const calls = [];
        const result = Float32Array.from(
            source,
            function (...args) {
                calls.push([this === thisArg, ...args]);
                return args[0] / 2;
            },
            thisArg
        );
        expect(calls).toEqual([
            [true, 5, 0],
            [true, 6, 1],
        ]);
        expect(result).toBeInstanceOf(Float32Array);
        expect([...result]).toEqual([2.5, 3]);
    }
});

test("iterables are read before the first call, array-like objects as the loop goes", () => {
    const array = [1, 2, 3];
    const clear = value => {
        array.length = 0;
        return value;
    };
    expect([...Int8Array.from(array, clear)]).toEqual([1, 2, 3]);

    const arrayLike = { 0: 1, 1: 2, length: 2 };
    const change = value => {
        arrayLike[1] = 7;
        arrayLike.length = 9;
        return value;
    };
    expect([...Int8Array.from(arrayLike, change)]).toEqual([1, 7]);
});

test("holes of an array are undefined and not looked up in its prototype again", () => {
    const seen = [];
    let result;
    Array.prototype[1] = "inherited";
    try {
        result = Float64Array.from([1, , 3], value => (seen.push(value), value));
    } finally {
        delete Array.prototype[1];
    }
    expect(seen).toEqual([1, "inherited", 3]);
    expect([...result]).toEqual([1, NaN, 3]);
    expect([...Float64Array.from([1, , 3], value => (value === undefined ? 2 : value))]).toEqual([1, 2, 3]);
});

test("mapped values convert once the mapper returned", () => {
    const log = [];
    const mapper = value => {
        log.push(`map ${value}`);
        return {
            valueOf() {
                log.push(`convert ${value}`);
                return value;
            },
        };
    };
    expect([...Uint8Array.from([1, 2], mapper)]).toEqual([1, 2]);
    expect(log).toEqual(["map 1", "convert 1", "map 2", "convert 2"]);
    expect(() => Uint8Array.from([1], () => 1n)).toThrow(TypeError);
    expect(() => BigInt64Array.from([1n], () => 1)).toThrow(TypeError);
});

test("a target that detaches while it is filled ignores the rest", () => {
    let target;
    const constructor = function (length) {
        return (target = new Uint8Array(length));
    };
    let calls = 0;
    const from = Uint8Array.from;
    const result = from.call(constructor, [1, 2, 3], value => {
        if (++calls === 2) detachArrayBuffer(target.buffer);
        return value;
    });
    expect(calls).toBe(3);
    expect(result).toBe(target);
    expect(result).toHaveLength(0);
});

test("an exception of the mapper ends the loop", () => {
    let calls = 0;
    expect(() =>
        Uint8Array.from([1, 2, 3], () => {
            if (++calls === 2) throw new Error("stop");
        })
    ).toThrowWithMessage(Error, "stop");
    expect(calls).toBe(2);
});
