test("length is 2", () => {
    expect(Object.assign).toHaveLength(2);
});

describe("property access ordering", () => {
    test("reads current values after a target setter", () => {
        const source = { a: 1, b: 2 };
        const target = {
            set a(value) {
                expect(value).toBe(1);
                source.b = 99;
            },
        };
        Object.assign(target, source);
        expect(target.b).toBe(99);
    });

    test("snapshots keys but observes deletion and enumerability changes", () => {
        const source = { a: 1, b: 2, c: 3 };
        Object.defineProperty(source, "hidden", { value: 4, configurable: true });
        const target = {
            set a(value) {
                delete source.b;
                Object.defineProperty(source, "c", { enumerable: false });
                Object.defineProperty(source, "hidden", { enumerable: true });
                source.added = 5;
            },
        };
        Object.assign(target, source);
        expect(target).not.toHaveProperty("b");
        expect(target).not.toHaveProperty("c");
        expect(target).not.toHaveProperty("added");
        expect(target.hidden).toBe(4);
    });

    test("observes data properties replaced by accessors with unchanged attributes", () => {
        const source = { a: 1, b: 2 };
        let getterCalls = 0;
        const target = {
            set a(value) {
                Object.defineProperty(source, "b", {
                    get() {
                        ++getterCalls;
                        return 42;
                    },
                    set(value) {},
                    enumerable: true,
                    configurable: true,
                });
            },
        };
        Object.assign(target, source);
        expect(target.b).toBe(42);
        expect(getterCalls).toBe(1);
    });

    test("source getters can change later properties", () => {
        const source = {
            get a() {
                delete this.b;
                this.c = 30;
                this.d = 40;
                return 10;
            },
            b: 2,
            c: 3,
        };
        expect(Object.assign({}, source)).toEqual({ a: 10, c: 30 });
    });

    test("does not invoke non-enumerable getters", () => {
        const source = { a: 1 };
        Object.defineProperty(source, "hidden", {
            get() {
                throw new Error("Unexpected getter");
            },
        });
        expect(Object.assign({}, source)).toEqual({ a: 1 });
    });

    test("preserves key order when a setter deletes and reinserts a key", () => {
        const source = { a: 1, b: 2, c: 3 };
        const order = [];
        const target = new Proxy(
            {},
            {
                set(target, key, value) {
                    order.push(key);
                    if (key === "a") {
                        delete source.b;
                        source.b = 20;
                    }
                    target[key] = value;
                    return true;
                },
            }
        );
        Object.assign(target, source);
        expect(order).toEqual(["a", "b", "c"]);
        expect(target.b).toBe(20);
    });

    test("uses integer, string, then symbol key order", () => {
        const first = Symbol("first");
        const second = Symbol("second");
        const source = { [first]: 1, b: 2, 10: 3, [second]: 4, a: 5, 2: 6 };
        const order = [];
        Object.assign(
            new Proxy(
                {},
                {
                    set(target, key) {
                        order.push(key);
                        return true;
                    },
                }
            ),
            source
        );
        expect(order).toEqual(["2", "10", "b", "a", first, second]);
    });

    test("preserves source proxy trap order", () => {
        const log = [];
        const source = new Proxy(
            { a: 1, b: 2 },
            {
                ownKeys(target) {
                    log.push("keys");
                    return ["b", "a"];
                },
                getOwnPropertyDescriptor(target, key) {
                    log.push("descriptor " + key);
                    return Reflect.getOwnPropertyDescriptor(target, key);
                },
                get(target, key) {
                    log.push("get " + key);
                    return target[key];
                },
            }
        );
        Object.assign(
            new Proxy(
                {},
                {
                    set(target, key) {
                        log.push("set " + key);
                        return true;
                    },
                }
            ),
            source
        );
        expect(log).toEqual(["keys", "descriptor b", "get b", "set b", "descriptor a", "get a", "set a"]);
    });
});

describe("target Set behavior", () => {
    test("invokes inherited setters", () => {
        const source = { a: 1, b: 2 };
        const target = Object.create({
            set a(value) {
                expect(this).toBe(target);
                source.b = 99;
            },
        });
        Object.assign(target, source);
        expect(Object.hasOwn(target, "a")).toBeFalse();
        expect(target.b).toBe(99);
    });

    test("preserves target attributes and normalizes new property attributes", () => {
        const target = {};
        Object.defineProperty(target, "a", { value: 0, writable: true });
        Object.assign(target, Object.freeze({ a: 1, b: 2 }));
        expect(Object.getOwnPropertyDescriptor(target, "a")).toEqual({
            value: 1,
            writable: true,
            enumerable: false,
            configurable: false,
        });
        expect(Object.getOwnPropertyDescriptor(target, "b")).toEqual({
            value: 2,
            writable: true,
            enumerable: true,
            configurable: true,
        });
    });

    test("keeps earlier writes when a later property is not writable", () => {
        for (const inherited of [false, true]) {
            const holder = {};
            Object.defineProperty(holder, "b", { value: 0 });
            const target = inherited ? Object.create(holder) : holder;
            expect(() => Object.assign(target, { a: 1, b: 2, c: 3 })).toThrow(TypeError);
            expect(target.a).toBe(1);
            expect(target.b).toBe(0);
            expect(target).not.toHaveProperty("c");
        }
    });

    test("keeps earlier writes when a later getter throws", () => {
        const target = {};
        expect(() =>
            Object.assign(target, {
                a: 1,
                get b() {
                    throw new Error("stop");
                },
                c: 3,
            })
        ).toThrowWithMessage(Error, "stop");
        expect(target).toEqual({ a: 1 });
    });

    test("handles non-extensible and frozen targets", () => {
        const target = Object.preventExtensions({ a: 0 });
        expect(() => Object.assign(target, { a: 1, b: 2 })).toThrow(TypeError);
        expect(target.a).toBe(1);
        expect(() => Object.assign(Object.freeze({ a: 0 }), { a: 1 })).toThrow(TypeError);
        expect(Object.assign(Object.freeze({}), {})).toEqual({});
    });

    test("invokes the inherited __proto__ setter", () => {
        const prototype = { inherited: 42 };
        const target = Object.assign({}, { ["__proto__"]: prototype, own: 1 });
        expect(Object.getPrototypeOf(target)).toBe(prototype);
        expect(Object.hasOwn(target, "__proto__")).toBeFalse();
        expect(target.own).toBe(1);
    });

    test("self assignment and multiple sources", () => {
        const target = { a: 1, b: 2 };
        expect(Object.assign(target, target, null, { b: 3 }, undefined, { c: 4 })).toBe(target);
        expect(target).toEqual({ a: 1, b: 3, c: 4 });
    });

    test("handles dictionary sources and transition to dictionary during copying", () => {
        const source = { a: 1, b: 2 };
        const target = {
            set a(value) {
                for (let i = 0; i < 200; ++i) source["key" + i] = i;
                source.b = 99;
            },
        };
        Object.assign(target, source);
        expect(target.b).toBe(99);
        expect(target).not.toHaveProperty("key0");
        const copy = Object.assign({}, source);
        expect(copy.b).toBe(99);
        expect(copy.key199).toBe(199);
    });

    test("handles null prototypes and exotic sources and targets", () => {
        const source = Object.create(null);
        source.a = 1;
        expect(Object.assign(Object.create(null), source).a).toBe(1);
        expect(Object.assign({}, "ab")).toEqual({ 0: "a", 1: "b" });
        expect(Object.assign({}, new Uint8Array([3, 4]))).toEqual({ 0: 3, 1: 4 });
        const array = [1, 2, 3];
        Object.assign(array, { length: 1 });
        expect(array).toEqual([1]);
    });

    test("reads mapped arguments after a target setter changes a parameter", () => {
        const copy = Function(
            "value",
            `
            const source = arguments;
            return Object.assign({ set first(value) {} }, source);
        `
        )(42);
        expect(copy[0]).toBe(42);

        const result = Function(
            "a",
            "b",
            `
            const source = arguments;
            const target = { set 0(value) { b = 99; } };
            return Object.assign(target, source);
        `
        )(1, 2);
        expect(result[1]).toBe(99);
    });

    test("copies enumerable function properties", () => {
        function source() {}
        source.a = 1;
        source.b = 2;
        expect(Object.assign({}, source)).toEqual({ a: 1, b: 2 });
    });
});

describe("errors", () => {
    test("first argument must coercible to object", () => {
        expect(() => {
            Object.assign(null);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
        expect(() => {
            Object.assign(undefined);
        }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
    });
});

describe("normal behavior", () => {
    test("returns first argument coerced to object", () => {
        const o = {};
        expect(Object.assign(o)).toBe(o);
        expect(Object.assign(o, {})).toBe(o);
        expect(Object.assign(42)).toEqual(new Number(42));
    });

    test("alters first argument object if sources are given", () => {
        const o = { foo: 0 };
        expect(Object.assign(o, { foo: 1 })).toBe(o);
        expect(o).toEqual({ foo: 1 });
    });

    test("merges objects", () => {
        const s = Symbol();
        expect(Object.assign({}, { foo: 0, bar: "baz" }, { [s]: [1, 2, 3] }, { foo: 1 }, { [42]: "test" })).toEqual({
            foo: 1,
            bar: "baz",
            [s]: [1, 2, 3],
            42: "test",
        });
    });
});

describe("copying properties", () => {
    test("onto empty and existing targets", () => {
        const source = { a: 1, b: "two", c: null };
        const copy = Object.assign({}, source);
        expect(Object.keys(copy)).toEqual(["a", "b", "c"]);
        expect(copy).not.toBe(source);
        copy.a = 5;
        expect(source.a).toBe(1);
        copy.d = 4;
        expect(Object.keys(source)).toEqual(["a", "b", "c"]);

        const target = { c: 0, a: 0 };
        expect(Object.keys(Object.assign(target, source))).toEqual(["c", "a", "b"]);
        expect(target.a).toBe(1);
        expect(target.c).toBeNull();
    });

    test("setters, read-only properties and accessors on the prototype chain of the target", () => {
        const calls = [];
        const prototype = {
            set a(value) {
                calls.push(value);
            },
        };
        const target = Object.create(prototype);
        Object.assign(target, { a: 1 });
        expect(calls).toEqual([1]);
        expect(Object.keys(target)).toEqual([]);

        const readOnly = Object.create(Object.defineProperty({}, "a", { value: 0, writable: false }));
        expect(() => Object.assign(readOnly, { a: 1 })).toThrow(TypeError);

        Object.defineProperty(Object.prototype, "assignedThroughObjectPrototype", {
            set(value) {
                calls.push(value);
            },
            configurable: true,
        });
        try {
            const result = Object.assign({}, { assignedThroughObjectPrototype: 2 });
            expect(calls).toEqual([1, 2]);
            expect(Object.keys(result)).toEqual([]);
        } finally {
            delete Object.prototype.assignedThroughObjectPrototype;
        }

        const withProto = Object.assign({}, JSON.parse('{"__proto__": {"x": 1}}'));
        expect(withProto.x).toBe(1);
        expect(Object.keys(withProto)).toEqual([]);
    });

    test("own read-only properties and accessors of the target", () => {
        const target = {};
        Object.defineProperty(target, "a", { value: 0, writable: false, enumerable: true });
        expect(() => Object.assign(target, { a: 1 })).toThrow(TypeError);
        let set = 0;
        const withSetter = {
            set a(value) {
                set = value;
            },
        };
        Object.assign(withSetter, { a: 3 });
        expect(set).toBe(3);
    });

    test("sources with accessors and non-default attributes", () => {
        const source = {
            get a() {
                return "got";
            },
        };
        Object.defineProperty(source, "hidden", { value: 1, enumerable: false });
        Object.defineProperty(source, "readOnly", { value: 2, enumerable: true, writable: false });
        const copy = Object.assign({}, source);
        expect(Object.getOwnPropertyDescriptor(copy, "a")).toEqual({
            value: "got",
            writable: true,
            enumerable: true,
            configurable: true,
        });
        expect(copy.hidden).toBeUndefined();
        expect(Object.getOwnPropertyDescriptor(copy, "readOnly").writable).toBeTrue();
    });
});

test("copies of objects of the same shape see later changes to Object.prototype", () => {
    const make = () => Object.freeze({ first: 1, second: 2 });
    for (let i = 0; i < 3; ++i) expect(Object.keys(Object.assign({}, make()))).toEqual(["first", "second"]);
    const copy = Object.assign({}, make());
    expect(Object.getOwnPropertyDescriptor(copy, "first")).toEqual({
        value: 1,
        writable: true,
        enumerable: true,
        configurable: true,
    });

    const calls = [];
    Object.defineProperty(Object.prototype, "second", {
        set(value) {
            calls.push(value);
        },
        configurable: true,
    });
    try {
        const result = Object.assign({}, make());
        expect(calls).toEqual([2]);
        expect(Object.keys(result)).toEqual(["first"]);
    } finally {
        delete Object.prototype.second;
    }
    expect(Object.keys(Object.assign({}, make()))).toEqual(["first", "second"]);
});

describe("copies without the internal methods", () => {
    test("several sources on a new object", () => {
        const result = Object.assign({}, { a: 1, b: 2 }, { b: 3, c: 4 }, { a: 5, d: 6 });
        expect(Object.keys(result)).toEqual(["a", "b", "c", "d"]);
        expect(result).toEqual({ a: 5, b: 3, c: 4, d: 6 });
        expect(Object.getOwnPropertyDescriptor(result, "c")).toEqual({
            value: 4,
            writable: true,
            enumerable: true,
            configurable: true,
        });
    });

    test("a frozen source gives writable and configurable properties", () => {
        const source = Object.freeze({ a: 1, b: 2 });
        for (const result of [Object.assign({}, source), Object.assign({ z: 0 }, source)]) {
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
        expect(Object.getOwnPropertyNames(Object.assign({}, source))).toEqual(["a", "b"]);
        expect(Object.getOwnPropertyNames(Object.assign({ z: 0 }, source))).toEqual(["z", "a", "b"]);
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
        const result = Object.assign({}, source);
        expect(log).toEqual(["a", "symbol"]);
        expect(Reflect.ownKeys(result)).toEqual(["a", "b", symbol]);

        const plain = { [symbol]: 1, a: 2 };
        const copy = Object.assign({}, plain);
        expect(Reflect.ownKeys(copy)).toEqual(["a", symbol]);
        expect(copy.a).toBe(2);
        expect(copy[symbol]).toBe(1);
        const merged = Object.assign({ z: 0 }, plain);
        expect(Reflect.ownKeys(merged)).toEqual(["z", "a", symbol]);
        expect(merged.a).toBe(2);
        expect(merged[symbol]).toBe(1);
    });

    test("a getter that removes a later property of a source with many properties", () => {
        const source = {
            get first() {
                delete source.key50;
                return 0;
            },
        };
        for (let i = 0; i < 200; ++i) source["key" + i] = i;
        const result = Object.assign({}, source);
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
        const result = Object.assign({}, new Point(), new Point());
        expect(result).toEqual({ x: 1, y: 2 });
        expect(Object.getPrototypeOf(result)).toBe(Object.prototype);
    });

    test("sources and targets with many properties", () => {
        const source = {};
        for (let i = 0; i < 200; ++i) source["key" + i] = i;
        const result = Object.assign({}, source, { extra: 1 }, source);
        expect(Object.keys(result)).toHaveLength(201);
        expect(Object.keys(result)[128]).toBe("key128");
        expect(result.key199).toBe(199);
        expect(result.extra).toBe(1);
    });

    test("a setter of the prototype takes the value", () => {
        const values = [];
        const prototype = {
            set b(value) {
                values.push(value);
            },
        };
        const result = Object.assign(Object.create(prototype), { a: 1 }, { a: 2, b: 3 });
        expect(Object.keys(result)).toEqual(["a"]);
        expect(result.a).toBe(2);
        expect(values).toEqual([3]);
    });

    test("a prototype that changes between calls", () => {
        const prototype = {};
        const make = () => ({ a: 1, b: 2 });
        expect(Object.keys(Object.assign(Object.create(prototype), { z: 0 }, make()))).toEqual(["z", "a", "b"]);
        expect(Object.keys(Object.assign(Object.create(prototype), { z: 0 }, make()))).toEqual(["z", "a", "b"]);

        const values = [];
        Object.defineProperty(prototype, "b", {
            set(value) {
                values.push(value);
            },
            configurable: true,
        });
        expect(Object.keys(Object.assign(Object.create(prototype), { z: 0 }, make()))).toEqual(["z", "a"]);
        expect(values).toEqual([2]);

        Object.defineProperty(prototype, "b", { value: 0, writable: false });
        expect(() => Object.assign(Object.create(prototype), { z: 0 }, make())).toThrow(TypeError);
    });

    test("one source copied to objects with different prototype chains", () => {
        const source = { payload: 42, other: 1 };
        const first = {};
        const parent = {};
        const second = Object.create(parent);
        const copy = prototype => Object.assign(Object.create(prototype), source);

        for (let i = 0; i < 3; ++i) {
            expect(copy(first)).toEqual(source);
            expect(copy(second)).toEqual(source);
        }

        runAfterMovingCollection(() => {
            expect(copy(first)).toEqual(source);
            expect(copy(second)).toEqual(source);
            Object.defineProperty(parent, "payload", {
                set(value) {
                    this.seen = value;
                },
            });
            const result = copy(second);
            expect(Object.hasOwn(result, "payload")).toBeFalse();
            expect(result.seen).toBe(42);
            expect(result.other).toBe(1);
            expect(copy(first)).toEqual(source);

            Object.defineProperty(first, "payload", { value: 0, writable: false });
            expect(() => copy(first)).toThrow(TypeError);
            expect(copy(second).seen).toBe(42);
        });
    });

    test("a property of %Object.prototype% that is not writable", () => {
        const make = () => ({ someKeyNothingElseUses: 1 });
        expect(Object.assign({}, make())).toEqual({ someKeyNothingElseUses: 1 });
        Object.defineProperty(Object.prototype, "someKeyNothingElseUses", {
            value: 0,
            writable: false,
            configurable: true,
        });
        try {
            expect(() => Object.assign({}, make())).toThrow(TypeError);
            expect(() => Object.assign({ z: 0 }, make())).toThrow(TypeError);
        } finally {
            delete Object.prototype.someKeyNothingElseUses;
        }
        expect(Object.assign({ z: 0 }, make())).toEqual({ z: 0, someKeyNothingElseUses: 1 });
    });

    test("an own __proto__ property of the source sets the prototype", () => {
        const source = JSON.parse('{ "a": 1, "__proto__": null }');
        for (const target of [{}, { z: 0 }]) {
            const result = Object.assign(target, source);
            expect(Object.getPrototypeOf(result)).toBeNull();
            expect(Object.hasOwn(result, "__proto__")).toBeFalse();
            expect(result.a).toBe(1);
        }
    });

    test("a getter that stops the target from taking properties", () => {
        const target = { z: 0 };
        const source = {
            a: 1,
            get b() {
                Object.preventExtensions(target);
                return 2;
            },
            c: 3,
        };
        expect(() => Object.assign(target, source)).toThrow(TypeError);
        expect(Object.keys(target)).toEqual(["z", "a"]);
    });

    test("targets that take no new properties or values", () => {
        expect(() => Object.assign(Object.preventExtensions({ z: 0 }), { a: 1 })).toThrow(TypeError);
        expect(() => Object.assign(Object.freeze({ a: 0 }), { a: 1 })).toThrow(TypeError);
        expect(Object.assign(Object.preventExtensions({ a: 0 }), { a: 1 })).toEqual({ a: 1 });
    });

    test("a function target keeps the attributes of the properties it makes when asked", () => {
        const prototype = {};
        const constructor = Object.assign(function () {}, { prototype, a: 1 });
        expect(Object.getOwnPropertyNames(constructor).filter(name => name === "prototype")).toHaveLength(1);
        expect(Object.getOwnPropertyDescriptor(constructor, "prototype")).toEqual({
            value: prototype,
            writable: true,
            enumerable: false,
            configurable: false,
        });
        expect(constructor.a).toBe(1);

        expect(() => Object.assign(function () {}, { name: "name" })).toThrow(TypeError);
        expect(() => Object.assign(function () {}, { length: 1 })).toThrow(TypeError);
        const withoutPrototype = Object.setPrototypeOf(function () {}, null);
        expect(() => Object.assign(withoutPrototype, { name: "name" })).toThrow(TypeError);
    });
});

describe("repeated copies between objects of the same shapes", () => {
    const repeat = (count, callback) => {
        for (let i = 0; i < count; ++i) callback(i);
    };

    test("onto targets that have some or all of the properties", () => {
        repeat(5, i => {
            const target = { a: 0, b: 0 };
            expect(Object.assign(target, { b: i, a: i + 1 })).toBe(target);
            expect(Object.entries(target)).toEqual([
                ["a", i + 1],
                ["b", i],
            ]);
            const partial = { b: 0, z: 0 };
            Object.assign(partial, { a: i, b: i, c: i });
            expect(Object.keys(partial)).toEqual(["b", "z", "a", "c"]);
            expect(partial.c).toBe(i);
        });
    });

    test("keeps the attributes of the properties the target has", () => {
        repeat(5, i => {
            const target = Object.defineProperty({}, "a", { value: 0, writable: true, enumerable: false });
            Object.assign(target, { a: i });
            expect(Object.getOwnPropertyDescriptor(target, "a")).toEqual({
                value: i,
                writable: true,
                enumerable: false,
                configurable: false,
            });
        });
    });

    test("strings before symbols, and no non-enumerable properties", () => {
        const symbol = Symbol("s");
        repeat(5, i => {
            const source = { [symbol]: i, x: i };
            Object.defineProperty(source, "hidden", { value: i, enumerable: false });
            const target = Object.assign({ y: 0 }, source);
            expect(Reflect.ownKeys(target)).toEqual(["y", "x", symbol]);
        });
    });

    test("targets with prototypes that take some of the properties", () => {
        const log = [];
        const parent = {
            set a(value) {
                log.push(value);
            },
        };
        const frozenParent = Object.freeze({ a: 1 });
        repeat(5, i => {
            const plain = Object.assign(Object.create({ p: 1 }), { a: i, b: i });
            expect(Object.keys(plain)).toEqual(["a", "b"]);
            const target = Object.assign(Object.create(parent), { a: i, b: i });
            expect(Object.keys(target)).toEqual(["b"]);
            expect(() => Object.assign(Object.create(frozenParent), { b: i, a: i })).toThrow(TypeError);
        });
        expect(log).toEqual([0, 1, 2, 3, 4]);
    });

    test("targets whose properties are accessors or read-only", () => {
        const log = [];
        repeat(5, i => {
            const target = {
                get a() {
                    return 0;
                },
                set a(value) {
                    log.push(value);
                },
            };
            Object.assign(target, { a: i });
            const readOnly = Object.defineProperty({ b: 0 }, "a", { value: 0, enumerable: true });
            expect(() => Object.assign(readOnly, { b: i, a: i })).toThrow(TypeError);
            expect(readOnly.b).toBe(i);
        });
        expect(log).toEqual([0, 1, 2, 3, 4]);
    });

    test("targets that are not extensible", () => {
        repeat(5, i => {
            const target = Object.preventExtensions({ a: 0 });
            expect(Object.assign(target, { a: i }).a).toBe(i);
            expect(() => Object.assign(target, { b: i })).toThrow(TypeError);
            expect(Object.isFrozen(Object.assign(Object.freeze({}), {}))).toBeTrue();
        });
    });

    test("the same source onto targets of many shapes", () => {
        const source = { a: 1, b: 2 };
        repeat(5, () => {
            for (const target of [{}, { a: 0 }, { c: 0 }, { b: 0, a: 0 }, Object.create(null)]) {
                const result = Object.assign(target, source);
                expect(result.a).toBe(1);
                expect(result.b).toBe(2);
            }
        });
        expect(Object.keys(Object.assign({ c: 0 }, source))).toEqual(["c", "a", "b"]);
    });

    test("a source onto itself", () => {
        const object = { a: 1, b: 2 };
        repeat(3, () => expect(Object.assign(object, object)).toEqual({ a: 1, b: 2 }));
    });

    test("object spreads onto objects with properties", () => {
        repeat(5, i => {
            const source = { a: i, b: i };
            const spread = { a: 0, z: 0, ...source };
            expect(Object.entries(spread)).toEqual([
                ["a", i],
                ["z", 0],
                ["b", i],
            ]);
            expect({ ...source, ...{ b: -1, c: i } }).toEqual({ a: i, b: -1, c: i });
        });
    });

    test("copies onto new objects after copies onto targets of other shapes", () => {
        const a = { sceneX: 1, sceneY: 2 };
        const b = { sceneX: 3, sceneY: 4 };
        expect(Object.assign(a, b)).toEqual({ sceneX: 3, sceneY: 4 });
        const c = Object.assign({ z: 0 }, b);
        const d = Object.assign(Object.create(null), b);
        repeat(5, i => {
            b.sceneX = i;
            expect(Object.entries({ ...b })).toEqual([
                ["sceneX", i],
                ["sceneY", 4],
            ]);
            expect(Object.assign({}, b)).toEqual({ sceneX: i, sceneY: 4 });
        });
        expect(Object.keys(c)).toEqual(["z", "sceneX", "sceneY"]);
        expect(Object.keys(d)).toEqual(["sceneX", "sceneY"]);
    });

    test("copies between objects of one shape and of an object onto itself", () => {
        const symbol = Symbol("s");
        const log = [];
        const make = i => {
            const object = {
                0: i,
                data: i,
                get accessor() {
                    log.push("get " + i);
                    return i;
                },
                set accessor(value) {
                    log.push("set " + i + " " + value);
                },
                [symbol]: i,
            };
            return object;
        };
        const first = make(1);
        const second = make(2);
        expect(Object.assign(first, second)).toBe(first);
        expect(log).toEqual(["get 2", "set 1 2"]);
        expect(first[0]).toBe(2);
        expect(first.data).toBe(2);
        expect(first[symbol]).toBe(2);
        expect(Reflect.ownKeys(first)).toEqual(["0", "data", "accessor", symbol]);

        log.length = 0;
        expect(Object.assign(second, second)).toBe(second);
        expect(log).toEqual(["get 2", "set 2 2"]);
        expect(second.data).toBe(2);

        repeat(3, i => {
            const plain = { p: i, q: i };
            const same = { p: 0, q: 0 };
            expect(Object.assign(same, plain)).toEqual({ p: i, q: i });
            expect(Object.assign(plain, plain)).toEqual({ p: i, q: i });
        });
        const frozen = Object.freeze({ p: 0, q: 0 });
        expect(() => Object.assign(frozen, { p: 1, q: 1 })).toThrow(TypeError);
        expect(Object.assign(frozen, {})).toBe(frozen);
    });

    test("a source copied onto more target shapes than it keeps plans for", () => {
        const source = i => ({ roundA: i, roundB: 2 });
        const parents = [{}, {}, {}, {}, null];
        // A target shape that lives on but takes no more copies, then targets of other shapes in turn.
        const deadEnd = Object.assign({ only: 0 }, source(0));
        repeat(100, i => {
            const target = Object.create(parents[i % parents.length]);
            expect(Object.assign(target, source(i))).toBe(target);
            expect(Object.entries(target)).toEqual([
                ["roundA", i],
                ["roundB", 2],
            ]);
        });
        expect(Object.keys(deadEnd)).toEqual(["only", "roundA", "roundB"]);
    });

    test("targets whose shapes died or moved, and new shapes in their place", () => {
        const source = i => ({ movedA: i, movedB: 2 });
        const expectCopied = (target, i, keys) => {
            expect(Object.assign(target, source(i))).toBe(target);
            expect(Object.keys(target)).toEqual([...keys, "movedA", "movedB"]);
            expect(target.movedA).toBe(i);
            expect(target.movedB).toBe(2);
        };
        const targetWithPrototype = (i, keys) => {
            const target = Object.create({ i });
            for (const key of keys) target[key] = 0;
            return target;
        };

        // Shapes of targets that die. The source takes plans for other shapes after they are collected.
        repeat(2, i => expectCopied(targetWithPrototype(i, ["x", "y", "z"]), i, ["x", "y", "z"]));
        gc();
        repeat(300, i => expectCopied(targetWithPrototype(i, i & 1 ? ["q"] : []), i, i & 1 ? ["q"] : []));

        // A target that lives on while its shape moves, and new shapes that may take the old place.
        const kept = targetWithPrototype(-1, ["x", "y", "z"]);
        expectCopied(kept, 1, ["x", "y", "z"]);
        runAfterMovingCollection(() => {
            repeat(300, i => expectCopied(targetWithPrototype(i, []), i, []));
            expectCopied(kept, 3, ["x", "y", "z"]);
            expectCopied(targetWithPrototype(0, ["x", "y", "z"]), 4, ["x", "y", "z"]);
        });
    });
});

test("bulk assignment of equal shapes handles aliasing and newly stored cells", () => {
    const make = i => ({ a: i, b: null, c: null, d: null, e: null, f: null, g: null, h: null, i: null });
    const target = make(0);
    runAfterMovingCollection(() => {
        for (let i = 0; i < 200; ++i) {
            const source = make(i);
            source.c = { i };
            source.h = { i: i + 1 };
            expect(Object.assign(target, source)).toBe(target);
            expect(Object.assign(target, target)).toBe(target);
        }
        gc();
        expect(target.a).toBe(199);
        expect(target.c.i).toBe(199);
        expect(target.h.i).toBe(200);
    });
});

test("indexed assignment overwrites a prefix, grows only for present indices and keeps named slots", () => {
    const target = { tag: "saved" };
    const source = [{}, 2, 3];
    expect(Object.assign(target, source)).toBe(target);
    expect(target.tag).toBe("saved");
    expect(target[0]).toBe(source[0]);
    expect(Object.keys(target)).toEqual(["0", "1", "2", "tag"]);
    expect(Object.assign([4, 5, 6, 7], source)).toEqual([...source, 7]);
    expect(Object.assign([4], source)).toEqual(source);
    expect(Object.assign(source, source)).toBe(source);
    const holey = [, 1, , 2, ,];
    expect(Object.assign([4, 5, 6], holey)).toEqual([4, 1, 6, 2]);
    expect(Object.assign([], holey)).toHaveLength(4);
    expect(Object.assign([], Array(100))).toHaveLength(0);
});

test("indexed assignment respects prototype setters, non-writable length and partial failure", () => {
    let written;
    const target = Object.create({
        set 0(value) {
            written = value;
        },
    });
    Object.assign(target, [1, 2]);
    expect(written).toBe(1);
    expect(Object.hasOwn(target, 0)).toBeFalse();
    expect(target[1]).toBe(2);

    for (const array of [Object.preventExtensions([0]), Object.defineProperty([0], "length", { writable: false })]) {
        expect(() => Object.assign(array, [1, 2])).toThrow(TypeError);
        expect(array).toEqual([1]);
    }

    const dest = [];
    let reads = 0;
    Object.assign(dest, [1, 2], {
        get 1() {
            ++reads;
            expect(dest[1]).toBe(2);
            return 3;
        },
    });
    expect(reads).toBe(1);
    expect(dest).toEqual([1, 3]);
});

test("a new dictionary key can conflict with an inherited setter", () => {
    const source = {};
    for (let i = 0; i < 256; ++i) source["name" + i] = i;
    let written;
    const prototype = {
        set late(value) {
            written = value;
        },
    };
    const copy = () => Object.assign(Object.create(prototype), source);
    expect(copy().name200).toBe(200);
    source.late = 42;
    const target = copy();
    expect(written).toBe(42);
    expect(Object.hasOwn(target, "late")).toBeFalse();
    delete source.late;
    expect(copy().name200).toBe(200);
    Object.defineProperty(prototype, "name200", { value: 0 });
    expect(() => copy()).toThrow(TypeError);
});

test("dictionary copies are independent after adding, reconfiguring and deleting properties", () => {
    const source = {};
    for (let i = 0; i < 256; ++i) source["name" + i] = i;
    const sym = Symbol("also copied");
    source[sym] = { value: 42 };
    delete source.name31;
    const keys = Reflect.ownKeys(source);
    const copy = Object.assign({}, source);
    const spread = { ...copy };
    const last = Object.assign({}, copy);
    source.newKey = 1;
    Object.defineProperty(copy, "name93", { enumerable: false });
    delete spread.name115;
    expect(Reflect.ownKeys(last)).toEqual(keys);
    expect(last[sym]).toBe(source[sym]);
    expect(Object.keys(last)).toContain("name93");
    expect(Object.keys(copy)).not.toContain("name93");
    expect(copy.name115).toBe(115);
    expect(last.name115).toBe(115);
    expect(spread.name115).toBeUndefined();
    expect(copy.newKey).toBeUndefined();
    expect(last.newKey).toBeUndefined();
    expect(source.name93).toBe(93);
    expect(source.name115).toBe(115);
    expect(Object.keys(source)).toContain("name93");
    Object.freeze(last);
    expect(Object.isFrozen(last)).toBeTrue();
    copy.name115 = 13;
    expect(last.name115).toBe(115);
});

test("assigning primitive and typed array sources uses their current indices", () => {
    const target = { x: 1 };
    const string = "a😀\ud802";
    Object.assign(target, string, null, 2n, Symbol(), false, undefined);
    expect(Object.keys(target)).toEqual(["0", "1", "2", "3", "x"]);
    for (let i = 0; i < string.length; ++i) expect(target[i]).toBe(string[i]);
    const buffer = new ArrayBuffer(16, { maxByteLength: 32 });
    const view = new Uint16Array(buffer, 2);
    view.set([1, 2, 3, 4, 5, 6, 7]);
    expect(Object.assign([], view)).toEqual([1, 2, 3, 4, 5, 6, 7]);
    buffer.resize(10);
    expect(Object.assign([], view)).toEqual([1, 2, 3, 4]);
    view[0] = 4;
    expect(Object.assign([0, 0, 0, 0, 1], view)).toEqual([4, 2, 3, 4, 1]);
    expect(Object.assign([0, 0, 0, 0], view)).toEqual([4, 2, 3, 4]);
    buffer.resize(0);
    expect(Object.assign([], view)).toHaveLength(0);
    view.a = 1;
    expect(Object.assign({}, view)).toEqual({ a: 1 });
    const big = new BigInt64Array([0n, -2n, 4261324n]);
    expect(Object.assign([], big)).toEqual([...big]);
});

test("indexed assignment observes changes to the view in target setters", () => {
    const view = new Uint8Array([1, 2, 3]);
    const target = Object.create({
        set 0(value) {
            view[1] = value + 40;
        },
    });
    Object.assign(target, view);
    expect(target[1]).toBe(41);
    expect(target[2]).toBe(3);
    const proxy = new Proxy(
        {},
        {
            set(obj, key, value) {
                obj[key] = value + "!";
                return true;
            },
        }
    );
    expect(Object.assign(proxy, "ab")).toEqual({ 0: "a!", 1: "b!" });
});
