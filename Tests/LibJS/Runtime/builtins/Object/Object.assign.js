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
