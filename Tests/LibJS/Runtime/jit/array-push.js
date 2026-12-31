// JIT code appends to arrays with Array.prototype.push inline, when nothing
// could observe the difference. These tests run every function many times,
// so that with a low JIT threshold they are compiled.

const iterations = 100;

function push(array, value) {
    return array.push(value);
}

function fill(count) {
    const array = [];
    for (let i = 0; i < count; ++i) push(array, i);
    return array;
}

describe("Array.prototype.push in JIT code", () => {
    test("appending and growing", () => {
        for (let i = 0; i < iterations; ++i) {
            const array = fill(i);
            expect(array.length).toBe(i);
            for (let j = 0; j < i; ++j) expect(array[j]).toBe(j);
        }
        const array = [1, 2];
        expect(push(array, "three")).toBe(3);
        expect(array).toEqual([1, 2, "three"]);
    });

    test("arrays it cannot append to unobservably", () => {
        for (let i = 0; i < iterations; ++i) fill(4);

        const frozen = Object.freeze([1]);
        expect(() => push(frozen, 2)).toThrow(TypeError);
        expect(frozen).toEqual([1]);

        const fixedLength = [1];
        Object.defineProperty(fixedLength, "length", { writable: false });
        expect(() => push(fixedLength, 2)).toThrow(TypeError);
        expect(fixedLength.length).toBe(1);

        const holey = [1, , 3];
        expect(push(holey, 4)).toBe(4);
        expect(holey[3]).toBe(4);

        const arrayLike = { length: 2, push: Array.prototype.push };
        expect(push(arrayLike, "x")).toBe(3);
        expect(arrayLike[2]).toBe("x");
        expect(arrayLike.length).toBe(3);

        class Subclass extends Array {}
        const subclass = new Subclass();
        expect(push(subclass, 5)).toBe(1);
        expect(subclass[0]).toBe(5);

        const proxied = new Proxy([], {});
        expect(push(proxied, 1)).toBe(1);
        expect(proxied[0]).toBe(1);
    });

    test("setters on the prototype chain", () => {
        for (let i = 0; i < iterations; ++i) fill(4);
        let setterCalls = 0;
        Object.defineProperty(Array.prototype, 2, {
            set(value) {
                ++setterCalls;
            },
            configurable: true,
        });
        try {
            const array = [0, 1];
            expect(push(array, 2)).toBe(3);
            expect(setterCalls).toBe(1);
            expect(Object.hasOwn(array, 2)).toBeFalse();
        } finally {
            delete Array.prototype[2];
        }
        expect(fill(4)).toEqual([0, 1, 2, 3]);
    });

    test("a push that is not of Array.prototype.push", () => {
        const array = [];
        array.push = function (value) {
            return "own push " + value;
        };
        expect(push(array, 1)).toBe("own push 1");
        expect(array.length).toBe(0);
    });

    test("several values at once", () => {
        const pushThree = (array, a, b, c) => array.push(a, b, c);
        for (let i = 0; i < iterations; ++i) {
            const array = [];
            for (let j = 0; j < i; ++j) expect(pushThree(array, j, -j, "x")).toBe(3 * j + 3);
            expect(array.length).toBe(3 * i);
            for (let j = 0; j < i; ++j) expect(array.slice(3 * j, 3 * j + 3)).toEqual([j, -j, "x"]);
        }
        expect(() => pushThree(Object.freeze([1]), 1, 2, 3)).toThrow(TypeError);
        const holey = [1, , 3];
        expect(pushThree(holey, 4, 5, 6)).toBe(6);
        expect(holey).toEqual([1, undefined, 3, 4, 5, 6]);
    });
});

test("push can grow holey storage or switch to sparse storage mid-call", () => {
    function append(array) {
        return array.push(4, 5, 6);
    }

    jit.prepare(append);
    for (let i = 0; i < 10; ++i) append([1, , 3]);
    expect(jit.compile(append)).toBe(jit.enabled);

    for (const length of [3, 1024, 1000000, 0x7fffffff, 0x80000000]) {
        const array = new Array(length);
        expect(append(array)).toBe(length + 3);
        expect(length - 1 in array).toBeFalse();
        expect(array[length]).toBe(4);
        expect(array[length + 1]).toBe(5);
        expect(array[length + 2]).toBe(6);
    }
    const large = new Array(0xfffffffe);
    expect(() => append(large)).toThrow(RangeError);
    expect(large.length).toBe(0xffffffff);
    expect(large[0xfffffffe]).toBe(4);
    expect(large[0xffffffff]).toBe(5);
    expect(large[0x100000000]).toBe(6);
});

test("pop returns undefined for holes and reads inherited properties", () => {
    function pop(array) {
        return array.pop();
    }

    jit.prepare(pop);
    for (let i = 0; i < 10; ++i) pop([1, , 3]);
    expect(jit.compile(pop)).toBe(jit.enabled);

    const array = [1, , 3];
    expect(pop(array)).toBe(3);
    expect(pop(array)).toBeUndefined();
    expect(pop(array)).toBe(1);
    expect(array.length).toBe(0);

    array.length = 0xffffffff;
    expect(pop(array)).toBeUndefined();
    expect(array.length).toBe(0xfffffffe);

    array.length = 2;
    Object.setPrototypeOf(array, { __proto__: Array.prototype, 1: "inherited" });
    expect(pop(array)).toBe("inherited");
    expect(array.length).toBe(1);
});
