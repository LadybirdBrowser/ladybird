// The keys `in` and hasOwnProperty() take in hot code, against what Reflect.has() and getOwnPropertyDescriptor() say.

function isIn(object, key) {
    return key in object;
}

function hasOwn(object, key) {
    return object.hasOwnProperty(key);
}

const symbol = Symbol("symbol");
class Base {
    inherited() {}
}
class Derived extends Base {
    constructor() {
        super();
        this["on-click"] = 1;
        this[7] = 2;
        this[symbol] = 3;
    }
}

const objects = [
    new Derived(),
    { "on-click": 1, "on-7": 2, 7: 3 },
    [0, , 2, 3, 4, 5, 6, 7, 8],
    function on() {},
    new String("on-click"),
    new Uint8Array(8),
    new BigInt64Array(8),
    Object.create(null),
    Object.freeze({ "on-click": undefined }),
];

// Each call makes the strings anew, so that none of them has been a key before.
const makeKeys = [
    part => "on-" + part("click"),
    part => "on-" + part("focus"),
    part => "on-" + part("7"),
    part => part("inheri") + part("ted"),
    part => "x-on-click-x".substring(2, 10),
    part => part("7") + "",
    part => part("") + "7",
    part => part("0") + "7",
    part => "-" + part("1"),
    part => "len" + part("gth"),
    part => "na" + part("me"),
    part => "proto" + part("type"),
    part => "toStr" + part("ing"),
    part => "on-\u00e9" + part("\u4e00"),
    () => 7,
    () => 1,
    () => 100,
    () => -1,
    () => -0,
    () => 1.5,
    () => symbol,
    () => Symbol.iterator,
    () => null,
    () => undefined,
    () => true,
    () => 7n,
];
const part = string => string.split("").join("");

test("in and hasOwnProperty() agree with the generic operations for every key", () => {
    for (let round = 0; round < 60; ++round) {
        for (const object of objects) {
            for (const makeKey of makeKeys) {
                if (isIn(object, makeKey(part)) !== Reflect.has(object, makeKey(part))) {
                    expect().fail(`${String(makeKey(part))} in ${Object.prototype.toString.call(object)}`);
                }
                if (
                    Object.getPrototypeOf(object) !== null &&
                    hasOwn(object, makeKey(part)) !==
                        (Reflect.getOwnPropertyDescriptor(object, makeKey(part)) !== undefined)
                ) {
                    expect().fail(`${String(makeKey(part))} of ${Object.prototype.toString.call(object)}`);
                }
            }
        }
    }
});

test("a key that was asked for finds the property once it is there, and no longer once it is gone", () => {
    const object = {};
    const key = suffix => "late-" + suffix;
    for (let i = 0; i < 200; ++i) {
        expect(isIn(object, key(i % 5))).toBeFalse();
        expect(hasOwn(object, key(i % 5))).toBeFalse();
        object[key(i % 5)] = i;
        expect(isIn(object, key(i % 5))).toBeTrue();
        expect(hasOwn(object, key(i % 5))).toBeTrue();
        delete object[key(i % 5)];
    }
});

test("in still throws for values that are no objects", () => {
    for (const value of [1, "string", null, undefined, true]) {
        expect(() => isIn(value, "on-" + part("click"))).toThrow(TypeError);
    }
});

test("an element presence test distinguishes holes from stored undefined and inherited values", () => {
    // NB: Use fresh code on each LIBJS_TEST_REPEAT run. Changing the prototype below causes an exit.
    const readPresent = new Function("array", "index", 'if (index in array) return array[index]; return "absent";');

    const array = [1, , undefined, 4];
    jit.prepare(readPresent);
    for (let i = 0; i < 10; ++i) readPresent(array, i % array.length);
    expect(jit.compile(readPresent)).toBe(jit.enabled);
    expect(readPresent(array, 1)).toBe("absent");
    expect(readPresent(array, 2)).toBeUndefined();
    expect(readPresent(array, 3)).toBe(4);
    expect(jit.exitCount(readPresent)).toBe(0);

    let reads = 0;
    Object.setPrototypeOf(array, {
        get 1() {
            ++reads;
            return 42;
        },
    });
    expect(readPresent(array, 1)).toBe(42);
    expect(reads).toBe(1);
});

test("in checks the prototype again after a callback fills a hole on it", () => {
    function visit(array, callback) {
        let sum = 0;
        for (let i = 0; i < array.length; ++i) {
            if (i in array) {
                sum += array[i];
                callback(i);
            }
        }
        return sum;
    }

    let install = false;
    function callback(i) {
        if (install && i === 0) Array.prototype[1] = 2;
    }
    const array = [1, , 3];
    jit.prepare(visit);
    for (let i = 0; i < 10; ++i) visit(array, callback);
    expect(jit.compile(visit)).toBe(jit.enabled);
    expect(visit(array, callback)).toBe(4);
    install = true;
    try {
        expect(visit(array, callback)).toBe(6);
    } finally {
        delete Array.prototype[1];
    }
});

test("indexed probes distinguish sparse own properties from inherited properties", () => {
    function query(object, key) {
        return Object.hasOwn(object, key) + 2 * object.propertyIsEnumerable(key) + 4 * (key in object);
    }
    const index = 1000000;
    const sparse = { [index]: true };
    jit.prepare(query);
    for (let i = 0; i < 10; ++i) query(sparse, index);
    expect(jit.compile(query)).toBe(jit.enabled);
    expect(query(sparse, index)).toBe(7);
    Object.defineProperty(sparse, index, { enumerable: false });
    expect(query(sparse, index)).toBe(5);
    expect(query(Object.create(sparse), index)).toBe(4);
    let calls = 0;
    const proxy = new Proxy(sparse, {
        has(target, key) {
            ++calls;
            return key === String(index);
        },
    });
    expect(query(Object.create(proxy), index)).toBe(4);
    expect(calls).toBe(1);
});
