// The iteration methods of %TypedArray%.prototype are written in JavaScript; these check what that must not change.

const NAMES = [
    "every",
    "filter",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "forEach",
    "map",
    "reduce",
    "reduceRight",
    "some",
];
const prototype = Object.getPrototypeOf(Uint8Array.prototype);

test("the functions look like any other builtin function", () => {
    for (const name of NAMES) {
        const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
        expect(descriptor.writable).toBeTrue();
        expect(descriptor.enumerable).toBeFalse();
        expect(descriptor.configurable).toBeTrue();
        expect(descriptor.value.name).toBe(name);
        expect(descriptor.value).toHaveLength(1);
        expect("prototype" in descriptor.value).toBeFalse();
        expect(() => new descriptor.value()).toThrow(TypeError);
    }
});

test("receivers are validated before the callback", () => {
    for (const name of NAMES) {
        for (const receiver of [undefined, null, 1, "a", {}, [1], new Proxy(new Uint8Array(1), {})])
            expect(() => prototype[name].call(receiver, 1)).toThrow(TypeError);

        const detached = new Uint8Array(1);
        detachArrayBuffer(detached.buffer);
        expect(() => detached[name](() => {})).toThrow(TypeError);

        expect(() => new Uint8Array(1)[name](1)).toThrowWithMessage(TypeError, "1 is not a function");
        expect(() => new Uint8Array(0)[name](1)).toThrowWithMessage(TypeError, "1 is not a function");
    }
});

test("own properties and accessors of the receiver are not looked at", () => {
    const array = new Uint8Array([1, 2, 3]);
    Object.defineProperty(array, "length", {
        get() {
            throw new Error("length was read");
        },
    });
    const seen = [];
    array.forEach(value => seen.push(value));
    expect(seen).toEqual([1, 2, 3]);
});

test("elements of a buffer that shrinks or detaches meanwhile are undefined", () => {
    const shrinking = new Uint8Array(new ArrayBuffer(4, { maxByteLength: 8 }));
    shrinking.set([1, 2, 3, 4]);
    let seen = [];
    shrinking.forEach((value, index) => {
        seen.push(value);
        if (index === 1) shrinking.buffer.resize(2);
    });
    expect(seen).toEqual([1, 2, undefined, undefined]);

    const detaching = new Uint8Array([1, 2, 3]);
    seen = [];
    const mapped = detaching.map((value, index) => {
        seen.push(value);
        if (index === 0) detachArrayBuffer(detaching.buffer);
        return 7;
    });
    expect(seen).toEqual([1, undefined, undefined]);
    expect([...mapped]).toEqual([7, 7, 7]);

    const filtered = new Float64Array([1, 2]);
    const kept = filtered.filter((value, index) => {
        if (index === 0) detachArrayBuffer(filtered.buffer);
        return true;
    });
    expect([...kept]).toEqual([1, NaN]);
});

test("elements added to a growing buffer are not visited", () => {
    const growing = new Uint8Array(new ArrayBuffer(2, { maxByteLength: 8 }));
    let calls = 0;
    growing.forEach(() => {
        ++calls;
        growing.buffer.resize(8);
    });
    expect(calls).toBe(2);
});

test("a result that detaches while it is filled ignores the rest", () => {
    let result;
    class Species extends Uint8Array {
        static get [Symbol.species]() {
            return function (length) {
                return (result = new Uint8Array(length));
            };
        }
    }
    const source = new Species([1, 2, 3]);
    let conversions = 0;
    const mapped = source.map((value, index) => {
        if (index === 1) detachArrayBuffer(result.buffer);
        return {
            valueOf() {
                ++conversions;
                return value;
            },
        };
    });
    expect(mapped).toBe(result);
    expect(mapped).toHaveLength(0);
    expect(conversions).toBe(3);
});

test("species constructors get the length and are checked", () => {
    const calls = [];
    const withSpecies = (array, species) => {
        array.constructor = { [Symbol.species]: species };
        return array;
    };
    const recording = function (...args) {
        calls.push(args);
        return new Int16Array(args[0]);
    };
    const mapped = withSpecies(new Uint8Array([1, 2, 3]), recording).map(value => value * 300);
    expect(mapped).toBeInstanceOf(Int16Array);
    expect([...mapped]).toEqual([300, 600, 900]);
    expect([...withSpecies(new Uint8Array([1, 2, 3]), recording).filter(value => value > 1)]).toEqual([2, 3]);
    expect(calls).toEqual([[3], [2]]);

    const failing = species => {
        for (const name of ["map", "filter"])
            expect(() => withSpecies(new Uint8Array(2), species)[name](() => 1)).toThrow(TypeError);
    };
    failing(Array);
    failing(BigInt64Array);
    failing(function () {
        return new Uint8Array(1);
    });
});

test("BigInt arrays convert like stores of elements do", () => {
    const source = new BigInt64Array([1n, 2n]);
    expect([...source.map(value => value * 2n)]).toEqual([2n, 4n]);
    expect(() => source.map(() => 1)).toThrow(TypeError);
    expect(source.reduce((sum, value) => sum + value)).toBe(3n);
});

test("this values, arguments and an explicitly undefined initial value", () => {
    const array = new Uint8Array([5, 6]);
    const thisArg = {};
    for (const name of NAMES.filter(name => !name.startsWith("reduce"))) {
        const expected = name.startsWith("findLast") ? [6, 1, array] : [5, 0, array];
        let first;
        array[name](function (...args) {
            first ??= [this, args];
        }, thisArg);
        expect(first[0]).toBe(thisArg);
        expect(first[1]).toHaveLength(3);
        for (let i = 0; i < 3; ++i) expect(first[1][i]).toBe(expected[i]);
    }
    for (const name of ["reduce", "reduceRight"]) {
        const accumulators = [];
        array[name]((accumulator, value) => {
            accumulators.push(accumulator);
            return value;
        }, undefined);
        expect(accumulators[0]).toBeUndefined();
        expect(accumulators).toHaveLength(2);
        expect(() => new Uint8Array(0)[name](() => {})).toThrow(TypeError);
        expect(new Uint8Array(0)[name](() => {}, undefined)).toBeUndefined();
    }
});
