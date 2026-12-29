const testObjSpread = obj => {
    expect(obj).toEqual({
        foo: 0,
        bar: 1,
        baz: 2,
        qux: 3,
    });
};

const testObjStrSpread = obj => {
    expect(obj).toEqual({ 0: "a", 1: "b", 2: "c", 3: "d" });
};

test("spread object literal inside object literal", () => {
    const obj = {
        foo: 0,
        ...{ bar: 1, baz: 2 },
        qux: 3,
    };
    testObjSpread(obj);
});

test("spread object with assigned property inside object literal", () => {
    const obj = { foo: 0, bar: 1, baz: 2 };
    obj.qux = 3;
    testObjSpread({ ...obj });
});

test("spread object inside object literal", () => {
    let a = { bar: 1, baz: 2 };
    const obj = { foo: 0, ...a, qux: 3 };
    testObjSpread(obj);
});

test("complex nested object spreading", () => {
    const obj = {
        ...{},
        ...{
            ...{ foo: 0, bar: 1, baz: 2 },
        },
        qux: 3,
    };
    testObjSpread(obj);
});

test("spread string in object literal", () => {
    const obj = { ..."abcd" };
    testObjStrSpread(obj);
});

test("spread array in object literal", () => {
    const obj = { ...["a", "b", "c", "d"] };
    testObjStrSpread(obj);
});

test("spread array with holes in object literal", () => {
    const obj = { ...[, , "a", , , , "b", "c", , "d", , ,] };
    expect(obj).toEqual({ 2: "a", 6: "b", 7: "c", 9: "d" });
});

test("spread string object in object literal", () => {
    const obj = { ...String("abcd") };
    testObjStrSpread(obj);
});

test("spread object with non-enumerable property", () => {
    const a = { foo: 0 };
    Object.defineProperty(a, "bar", {
        value: 1,
        enumerable: false,
    });
    const obj = { ...a };
    expect(obj.foo).toBe(0);
    expect(obj).not.toHaveProperty("bar");
});

test("spread object with symbol keys", () => {
    const s = Symbol("baz");
    const a = {
        foo: "bar",
        [s]: "qux",
    };
    const obj = { ...a };
    expect(obj.foo).toBe("bar");
    expect(obj[s]).toBe("qux");
});

test("spread creates independent property storage", () => {
    const source = { a: 1, b: 2, c: 3, d: 4 };
    const result = { ...source };

    source.a = 10;
    result.b = 20;
    result.e = 5;

    expect(source).toEqual({ a: 10, b: 2, c: 3, d: 4 });
    expect(result).toEqual({ a: 1, b: 20, c: 3, d: 4, e: 5 });
    expect(Object.getPrototypeOf(result)).toBe(Object.prototype);
});

test("spread normalizes property attributes", () => {
    const source = Object.freeze({ a: 1, b: 2, c: 3 });
    const result = { ...source };

    expect(Object.getOwnPropertyDescriptor(result, "a")).toEqual({
        value: 1,
        writable: true,
        enumerable: true,
        configurable: true,
    });

    result.a = 10;
    expect(result.a).toBe(10);
});

test("spreading non-spreadable values", () => {
    let empty = {
        ...undefined,
        ...null,
        ...1,
        ...true,
        ...function () {},
        ...Date,
    };
    expect(Object.getOwnPropertyNames(empty)).toHaveLength(0);
});

test("respects custom Symbol.iterator method", () => {
    let o = {
        [Symbol.iterator]() {
            return {
                i: 0,
                next() {
                    if (this.i++ == 3) {
                        return { done: true };
                    }
                    return { value: this.i, done: false };
                },
            };
        },
    };

    let a = [...o];
    expect(a).toEqual([1, 2, 3]);
});

test("object with numeric indices", () => {
    const obj = { 0: 0, 1: 1, foo: "bar" };
    const result = { ...obj };
    expect(result).toHaveProperty("0", 0);
    expect(result).toHaveProperty("1", 1);
    expect(result).toHaveProperty("foo", "bar");
});

describe("modification of spreadable objects during spread", () => {
    test("spreading object", () => {
        const object = {
            0: 0,
            2: 2,
            9999: 9999,
            bar: 44,
            get 3() {
                object[4] = 4;
                object[5000] = 5000;
                return 3;
            },
        };

        const result = { ...object };
        expect(Object.getOwnPropertyNames(result)).toHaveLength(5);
        expect(Object.getOwnPropertyNames(result)).not.toContain("4");
        expect(Object.getOwnPropertyNames(result)).toContain("bar");
    });

    test("spreading array", () => {
        const array = [0];
        array[2] = 2;
        array[999] = 999;
        Object.defineProperty(array, 3, {
            get() {
                array[4] = 4;
                array[1000] = 1000;
                return 3;
            },
            enumerable: true,
        });

        const objectResult = { ...array };
        expect(Object.getOwnPropertyNames(objectResult)).toHaveLength(4);
        expect(Object.getOwnPropertyNames(objectResult)).not.toContain("4");

        const arrayResult = [...array];
        expect(arrayResult).toHaveLength(1001);
        expect(arrayResult).toHaveProperty("0", 0);
        expect(arrayResult).toHaveProperty("2", 2);
        expect(arrayResult).toHaveProperty("3", 3);
        // Yes the in flight added items need to be here in this case! (since it uses an iterator)
        expect(arrayResult).toHaveProperty("4", 4);
        expect(arrayResult).toHaveProperty("999", 999);
        expect(arrayResult).toHaveProperty("1000", 1000);
    });
});

test("allows assignment expressions", () => {
    expect("({ ...a = { hello: 'world' } })").toEval();
    expect("({ ...a += 'hello' })").toEval();
    expect("({ ...a -= 'hello' })").toEval();
    expect("({ ...a **= 'hello' })").toEval();
    expect("({ ...a *= 'hello' })").toEval();
    expect("({ ...a /= 'hello' })").toEval();
    expect("({ ...a %= 'hello' })").toEval();
    expect("({ ...a <<= 'hello' })").toEval();
    expect("({ ...a >>= 'hello' })").toEval();
    expect("({ ...a >>>= 'hello' })").toEval();
    expect("({ ...a &= 'hello' })").toEval();
    expect("({ ...a ^= 'hello' })").toEval();
    expect("({ ...a |= 'hello' })").toEval();
    expect("({ ...a &&= 'hello' })").toEval();
    expect("({ ...a ||= 'hello' })").toEval();
    expect("({ ...a ??= 'hello' })").toEval();
    expect("function* test() { return ({ ...yield a }); }").toEval();
});

test("spreading null-proto objects", () => {
    const obj = {
        __proto__: null,
        hello: "world",
        friends: "well hello",
        toString() {
            expect().fail("called toString()");
        },
        valueOf() {
            expect().fail("called valueOf()");
        },
    };
    let res;
    expect(() => {
        res = { ...obj };
    }).not.toThrow();
    expect(res).toHaveProperty("hello", "world");
    expect(res).toHaveProperty("friends", "well hello");
});

describe("copies without the internal methods", () => {
    test("several sources", () => {
        const result = { ...{ a: 1, b: 2 }, ...{ b: 3, c: 4 }, a: 5, ...{ d: 6 } };
        expect(Object.keys(result)).toEqual(["a", "b", "c", "d"]);
        expect(result).toEqual({ a: 5, b: 3, c: 4, d: 6 });
    });

    test("a frozen source gives writable and configurable properties", () => {
        const source = Object.freeze({ a: 1, b: 2 });
        for (const result of [{ ...source }, { z: 0, ...source }]) {
            expect(Object.getOwnPropertyDescriptor(result, "b")).toEqual({
                value: 2,
                writable: true,
                enumerable: true,
                configurable: true,
            });
            expect(Object.isFrozen(result)).toBeFalse();
        }
    });

    test("properties that are not enumerable stay behind", () => {
        const source = { a: 1 };
        Object.defineProperty(source, "hidden", { value: 2, enumerable: false });
        source.b = 3;
        expect(Object.getOwnPropertyNames({ ...source })).toEqual(["a", "b"]);
        expect(Object.getOwnPropertyNames({ z: 0, ...source })).toEqual(["z", "a", "b"]);
    });

    test("symbols come after strings", () => {
        const symbol = Symbol("symbol");
        const log = [];
        const source = {
            get [symbol]() {
                log.push("symbol");
                return 1;
            },
            get a() {
                log.push("a");
                return 2;
            },
            b: 3,
        };
        const result = { ...source };
        expect(log).toEqual(["a", "symbol"]);
        expect(Reflect.ownKeys(result)).toEqual(["a", "b", symbol]);
        expect(Object.getOwnPropertyDescriptor(result, "a")).toEqual({
            value: 2,
            writable: true,
            enumerable: true,
            configurable: true,
        });

        const plain = { [symbol]: 1, a: 2 };
        const copy = { ...plain };
        expect(Reflect.ownKeys(copy)).toEqual(["a", symbol]);
        expect(copy.a).toBe(2);
        expect(copy[symbol]).toBe(1);
        const merged = { z: 0, ...plain };
        expect(Reflect.ownKeys(merged)).toEqual(["z", "a", symbol]);
        expect(merged.a).toBe(2);
        expect(merged[symbol]).toBe(1);
    });

    test("a getter that removes a later property", () => {
        const source = {
            a: 1,
            get b() {
                delete source.c;
                source.d = 4;
                return 2;
            },
            c: 3,
        };
        expect({ ...source }).toEqual({ a: 1, b: 2 });
    });

    test("a getter that removes a later property of a source with many properties", () => {
        const source = {
            get first() {
                delete source.key50;
                return 0;
            },
        };
        for (let i = 0; i < 200; ++i) source["key" + i] = i;
        const result = { ...source };
        expect(Object.hasOwn(result, "key50")).toBeFalse();
        expect(Object.keys(result)).toHaveLength(200);
        expect(result.first).toBe(0);
        expect(result.key49).toBe(49);
        expect(result.key51).toBe(51);
        expect(result.key199).toBe(199);
    });

    test("instances of a class", () => {
        class Point {
            constructor() {
                this.x = 1;
                this.y = 2;
            }
        }
        const result = { ...new Point() };
        expect(result).toEqual({ x: 1, y: 2 });
        expect(Object.getPrototypeOf(result)).toBe(Object.prototype);
    });

    test("sources with many properties", () => {
        const source = {};
        for (let i = 0; i < 200; ++i) source["key" + i] = i;
        const result = { ...source, extra: 1, ...source };
        expect(Object.keys(result)).toHaveLength(201);
        expect(Object.keys(result)[128]).toBe("key128");
        expect(result.key199).toBe(199);
    });

    test("a property takes the place of an accessor and of a method", () => {
        const result = {
            get a() {
                return 1;
            },
            b() {},
            ...{ a: 2, b: 3 },
        };
        expect(Object.getOwnPropertyDescriptor(result, "a")).toEqual({
            value: 2,
            writable: true,
            enumerable: true,
            configurable: true,
        });
        expect(result.b).toBe(3);
    });

    test("the prototype chain takes no part", () => {
        Object.defineProperty(Object.prototype, "someKeyNothingElseUses", {
            set() {
                expect().fail("called the setter");
            },
            configurable: true,
        });
        try {
            for (const result of [{ ...{ someKeyNothingElseUses: 1 } }, { z: 0, ...{ someKeyNothingElseUses: 1 } }]) {
                expect(Object.hasOwn(result, "someKeyNothingElseUses")).toBeTrue();
            }
        } finally {
            delete Object.prototype.someKeyNothingElseUses;
        }

        const source = JSON.parse('{ "a": 1, "__proto__": null }');
        for (const result of [{ ...source }, { z: 0, ...source }]) {
            expect(Object.getPrototypeOf(result)).toBe(Object.prototype);
            expect(Object.getOwnPropertyDescriptor(result, "__proto__")).toEqual({
                value: null,
                writable: true,
                enumerable: true,
                configurable: true,
            });
        }
    });

    test("the rest of an object", () => {
        const symbol = Symbol("symbol");
        const { a, [symbol]: taken, ...rest } = { a: 1, b: 2, [symbol]: 3, c: 4 };
        expect(Reflect.ownKeys(rest)).toEqual(["b", "c"]);
    });
});

test("copies of a dictionary keep their own slots, attributes, and enumeration order", () => {
    const source = Object.create(null);
    const symbol = Symbol("key");
    for (let i = 0; i < 200; ++i) source["key" + i] = i;
    source[symbol] = 900;
    delete source.key8;
    source.key8 = 800;
    delete source.key9;
    const spread = { ...source };
    const assigned = Object.assign({}, source);
    const keys = Reflect.ownKeys(source);

    expect(Object.getPrototypeOf(spread)).toBe(Object.prototype);
    expect(Reflect.ownKeys(assigned)).toEqual(keys);
    source.key1 = -1;
    delete source.key10;
    Object.defineProperty(spread, "key20", { enumerable: false });
    delete assigned[symbol];
    gc();

    expect(Reflect.ownKeys(spread)).toEqual(keys);
    expect(spread.key1).toBe(1);
    expect(assigned.key10).toBe(10);
    expect(spread[symbol]).toBe(900);
    expect(assigned[symbol]).toBeUndefined();
    expect(spread.propertyIsEnumerable("key20")).toBeFalse();
    expect(assigned.propertyIsEnumerable("key20")).toBeTrue();
    expect(Object.hasOwn({ ...spread }, "key20")).toBeFalse();
});

test("copying a dictionary observes setters and the difference between assignment and spread", () => {
    const source = {};
    for (let i = 0; i < 200; ++i) source["key" + i] = i;
    let calls = 0;
    const prototype = {
        set key50(value) {
            ++calls;
            this.seen = value;
            source.key140 = "changed";
        },
    };
    const assigned = Object.assign(Object.create(prototype), source);
    expect(calls).toBe(1);
    expect(assigned.seen).toBe(50);
    expect(assigned.key140).toBe("changed");
    expect(Object.hasOwn(assigned, "key50")).toBeFalse();

    Object.defineProperty(source, "__proto__", {
        value: prototype,
        enumerable: true,
        writable: true,
        configurable: true,
    });
    const spread = { ...source };
    expect(Object.hasOwn(spread, "__proto__")).toBeTrue();
    expect(Object.getPrototypeOf(spread)).toBe(Object.prototype);
    expect(Object.getPrototypeOf(Object.assign({}, source))).toBe(prototype);
    expect(() => Object.assign(Object.preventExtensions({}), source)).toThrow(TypeError);
});
