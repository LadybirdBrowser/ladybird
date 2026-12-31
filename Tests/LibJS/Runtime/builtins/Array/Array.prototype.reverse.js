test("length is 0", () => {
    expect(Array.prototype.reverse).toHaveLength(0);
});

describe("basic functionality", () => {
    test("Odd length array", () => {
        var array = [1, 2, 3];
        expect(array.reverse()).toEqual([3, 2, 1]);
        expect(array).toEqual([3, 2, 1]);
    });

    test("Even length array", () => {
        var array = [1, 2];
        expect(array.reverse()).toEqual([2, 1]);
        expect(array).toEqual([2, 1]);
    });

    test("Empty array", () => {
        var array = [];
        expect(array.reverse()).toEqual([]);
        expect(array).toEqual([]);
    });
});

test("reverse reads the lower value before checking the upper index", () => {
    const log = [];
    const object = new Proxy([undefined, ,], {
        has(target, key) {
            log.push("has " + key);
            return Reflect.has(target, key);
        },
        get(target, key, receiver) {
            log.push("get " + key);
            if (key === "0" && !Object.hasOwn(target, 1)) target[1] = 42;
            return Reflect.get(target, key, receiver);
        },
        set(target, key, value, receiver) {
            log.push("set " + key);
            return Reflect.set(target, key, value, receiver);
        },
    });
    Array.prototype.reverse.call(object);
    expect(log).toEqual(["get length", "has 0", "get 0", "has 1", "get 1", "set 0", "set 1"]);
    expect(object[0]).toBe(42);
    expect(Object.hasOwn(object, 1)).toBeTrue();
    expect(object[1]).toBeUndefined();
});

describe("arrays of every kind", () => {
    test("packed arrays reverse in place", () => {
        const array = [1, "two", null, undefined, {}, 6.5];
        const object = array[4];
        expect(array.reverse()).toBe(array);
        expect(array).toEqual([6.5, object, undefined, null, "two", 1]);
        const long = Array.from({ length: 301 }, (_, i) => i);
        long.reverse();
        expect(long[0]).toBe(300);
        expect(long[150]).toBe(150);
        expect(long[300]).toBe(0);
    });

    test("trailing holes beyond the allocated elements become leading holes", () => {
        const array = [1, , 3];
        array.length = 100;
        array.reverse();
        expect(Object.keys(array)).toEqual(["97", "99"]);
        expect(array[97]).toBe(3);
        expect(array[99]).toBe(1);
    });

    test("frozen arrays throw and stay as they are", () => {
        const frozen = Object.freeze([1, 2, 3]);
        expect(() => frozen.reverse()).toThrow(TypeError);
        expect(frozen).toEqual([1, 2, 3]);
    });

    test("sealed, non-extensible and fixed-length arrays reverse", () => {
        const sealed = Object.seal([1, 2, 3]);
        const nonExtensible = Object.preventExtensions([1, 2, 3]);
        const fixedLength = [1, 2, 3];
        Object.defineProperty(fixedLength, "length", { writable: false });
        for (const array of [sealed, nonExtensible, fixedLength]) expect(array.reverse()).toEqual([3, 2, 1]);
        expect(fixedLength).toHaveLength(3);
    });

    test("elements with accessors and holes take the steps", () => {
        const calls = [];
        const array = [1, 2, 3];
        Object.defineProperty(array, 0, {
            get() {
                calls.push("get");
                return "got";
            },
            set(value) {
                calls.push("set " + value);
            },
            configurable: true,
        });
        array.reverse();
        expect(calls).toEqual(["get", "set 3"]);
        expect(array[2]).toBe("got");
        const holey = [1, , 3, , 5, 6];
        holey.reverse();
        expect(holey).toEqual([6, 5, , 3, , 1]);
        expect(Object.hasOwn(holey, 2)).toBeFalse();
        expect(Object.hasOwn(holey, 4)).toBeFalse();
    });

    test("arrays that are targets of proxies reverse", () => {
        const target = [1, 2, 3];
        const proxy = new Proxy(target, {});
        expect(target.reverse()).toEqual([3, 2, 1]);
        expect(proxy[0]).toBe(3);
    });
});
