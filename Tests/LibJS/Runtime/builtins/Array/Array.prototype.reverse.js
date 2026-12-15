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
