// Compiled code calls Object.assign without a native frame, through a helper that copies the properties of ordinary
// sources onto the target in one go like the builtin does, and calls the builtin for everything else. Every case must
// give what the builtin gives, in the same order of observable steps, and the compiled code must keep its fast path
// after such a call.

function compiled(source, warmUp) {
    const f = new Function("target", "a", "b", "c", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const wide = {};
for (let i = 0; i < 20; ++i) wide["wide" + i] = i;

const plain = i => [{}, { x: i, y: 2 }, { z: 3 }, undefined];
const copyOne = () => compiled("return Object.assign({}, a);", plain);
const assignOne = () => compiled("return Object.assign(target, a);", plain);
const assignThree = () => compiled("return Object.assign(target, a, b, c);", plain);

// The calls that the helper declines go to the builtin. Nothing else leaves the compiled code.
function expectOnlyDeclinesExited(f) {
    if (!jit.forcesExits) expect(jit.exitSites(f).every(site => site.startsWith("SlowPath@"))).toBeTrue();
}

function expectFastPathKept(f) {
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) {
        expect(jit.exitSites(f)).toEqual([]);
        expect(jit.discardCount(f)).toBe(0);
    }
}

test("copies the properties of a plain source into a new object", () => {
    const copy = copyOne();
    const source = { a: 1, b: 2, c: 3 };
    const result = copy(undefined, source);
    expect(result).not.toBe(source);
    expect(Object.entries(result)).toEqual([
        ["a", 1],
        ["b", 2],
        ["c", 3],
    ]);
    result.d = 4;
    expect(source.d).toBeUndefined();
    expect(copy(undefined, null)).toEqual({});
    expect(copy(undefined, undefined)).toEqual({});
    expect(copy(undefined, {})).toEqual({});
    const descriptor = Object.getOwnPropertyDescriptor(copy(undefined, { p: 1 }), "p");
    expect(descriptor).toEqual({ value: 1, writable: true, enumerable: true, configurable: true });
    const many = {};
    for (let i = 0; i < 100; ++i) many["p" + i] = i;
    expect(Object.keys(copy(undefined, many)).length).toBe(100);
    expectFastPathKept(copy);
});

test("copies onto new objects keep their plan after copies onto other targets", () => {
    const a = { keptX: 1, keptY: 2 };
    const b = { keptX: 3, keptY: 4 };
    // Copies between objects of one shape, and onto targets of other shapes that live on.
    expect(Object.assign(a, b)).toEqual({ keptX: 3, keptY: 4 });
    expect(Object.assign(b, b)).toEqual({ keptX: 3, keptY: 4 });
    const others = [Object.assign({ z: 0 }, b), Object.assign(Object.create(null), b), Object.assign([], b)];
    expect(Object.keys(others[0])).toEqual(["z", "keptX", "keptY"]);
    expect(Object.keys(others[1])).toEqual(["keptX", "keptY"]);
    const copy = copyOne();
    const spread = compiled("return { ...a };", plain);
    for (let i = 0; i < 5; ++i) {
        b.keptX = i;
        expect(Object.entries(copy(undefined, b))).toEqual([
            ["keptX", i],
            ["keptY", 4],
        ]);
        expect(spread(undefined, b)).toEqual({ keptX: i, keptY: 4 });
    }
    expectFastPathKept(copy);
    expect(jit.isCompiled(spread)).toBe(jit.enabled);
});

test("sources a new object does not take in one go", () => {
    const copy = copyOne();
    const symbol = Symbol("s");
    const withSymbol = { [symbol]: 1, a: 2 };
    Object.defineProperty(withSymbol, "hidden", { value: 3, enumerable: false });
    withSymbol.b = 4;
    const result = copy(undefined, withSymbol);
    expect(Reflect.ownKeys(result)).toEqual(["a", "b", symbol]);
    expect(result.hidden).toBeUndefined();
    const log = [];
    const getter = {
        a: 1,
        get b() {
            log.push("get b");
            return this.a + 1;
        },
    };
    expect(copy(undefined, getter)).toEqual({ a: 1, b: 2 });
    expect(log).toEqual(["get b"]);
    expect(copy(undefined, [1, 2])).toEqual({ 0: 1, 1: 2 });
    expect(copy(undefined, "ab")).toEqual({ 0: "a", 1: "b" });
    expect(copy(undefined, 5)).toEqual({});
    const deleted = { a: 1, b: 2, c: 3 };
    delete deleted.b;
    expect(Object.keys(copy(undefined, deleted))).toEqual(["a", "c"]);
    const proxyLog = [];
    const proxy = new Proxy(
        { p: 1 },
        {
            ownKeys(target) {
                proxyLog.push("ownKeys");
                return Reflect.ownKeys(target);
            },
        }
    );
    expect(copy(undefined, proxy)).toEqual({ p: 1 });
    expect(proxyLog).toEqual(["ownKeys"]);
    expect(copy(undefined, { a: 1 })).toEqual({ a: 1 });
    expectOnlyDeclinesExited(copy);
});

test("a setter on Object.prototype runs for a new object", () => {
    const copy = copyOne();
    expect(copy(undefined, { late: 1 })).toEqual({ late: 1 });
    const log = [];
    Object.defineProperty(Object.prototype, "late", {
        set(value) {
            log.push("late " + value);
        },
        configurable: true,
    });
    try {
        const result = copy(undefined, { late: 2, other: 3 });
        expect(log).toEqual(["late 2"]);
        expect(Object.keys(result)).toEqual(["other"]);
    } finally {
        delete Object.prototype.late;
    }
    expect(copy(undefined, { late: 4 })).toEqual({ late: 4 });
});

// NB: A source shape keeps plans for two target shapes, and the runner may repeat a test, so all runs share the parent.
const parent = { p: 1 };

test("targets with properties and prototypes take the properties in one go", () => {
    const assign = assignOne();
    const target = {};
    expect(assign(target, null)).toBe(target);
    for (let i = 0; i < 3; ++i) {
        const existing = { z: 0, a: 0 };
        expect(assign(existing, { a: i, b: 2 })).toBe(existing);
        expect(Object.entries(existing)).toEqual([
            ["z", 0],
            ["a", i],
            ["b", 2],
        ]);
        const same = { a: 0, b: 0 };
        expect(assign(same, { b: 2, a: i })).toEqual({ a: i, b: 2 });
        const child = assign(Object.create(parent), { c: i, d: 2 });
        expect(Object.getPrototypeOf(child)).toBe(parent);
        expect(Object.keys(child)).toEqual(["c", "d"]);
    }
    expectFastPathKept(assign);
    expect(() => assign(Object.freeze({ a: 0 }), { a: 1 })).toThrow(TypeError);
    expectOnlyDeclinesExited(assign);
});

test("copies the properties of plain sources", () => {
    const assign = assignThree();
    const target = {};
    expect(assign(target, { a: 1, b: 2 }, { b: 3, c: 4 }, { d: 5 })).toBe(target);
    expect(Object.keys(target)).toEqual(["a", "b", "c", "d"]);
    expect(Object.values(target)).toEqual([1, 3, 4, 5]);
    const existing = { c: 0, a: 0 };
    assign(existing, { a: 1 }, null, { b: 2 });
    expect(Object.entries(existing)).toEqual([
        ["c", 0],
        ["a", 1],
        ["b", 2],
    ]);
    const descriptor = Object.getOwnPropertyDescriptor(assign({}, { p: 1 }), "p");
    expect(descriptor).toEqual({ value: 1, writable: true, enumerable: true, configurable: true });
    expectFastPathKept(assign);
});

test("copies string keys before symbols and skips what is not enumerable", () => {
    const assign = assignOne();
    const symbol = Symbol("s");
    const source = { [symbol]: 1, a: 2 };
    Object.defineProperty(source, "hidden", { value: 3, enumerable: false });
    source.b = 4;
    const target = assign({}, source);
    expect(Reflect.ownKeys(target)).toEqual(["a", "b", symbol]);
    expect(target[symbol]).toBe(1);
    expect(target.hidden).toBeUndefined();
    expectFastPathKept(assign);
});

test("calls getters of sources and setters of targets in order", () => {
    const assign = assignThree();
    const log = [];
    const first = {
        a: 1,
        get b() {
            log.push("get b");
            return 2;
        },
    };
    const second = {
        get c() {
            log.push("get c");
            return 3;
        },
    };
    const target = {
        set a(value) {
            log.push("set a " + value);
        },
    };
    assign(target, first, second);
    expect(log).toEqual(["set a 1", "get b", "get c"]);
    expect(target.b).toBe(2);
    expect(target.c).toBe(3);

    // A setter on the prototype of the target, also one added after the code was compiled.
    const prototype = {};
    const child = Object.create(prototype);
    assign(child, { p: 1 });
    Object.defineProperty(prototype, "q", {
        set(value) {
            log.push("set q " + value);
        },
    });
    assign(child, { q: 2, r: 3 });
    expect(log.slice(3)).toEqual(["set q 2"]);
    expect(Object.keys(child)).toEqual(["p", "r"]);
    expectOnlyDeclinesExited(assign);
});

test("a later source with a getter is copied after the earlier ones", () => {
    const assign = assignThree();
    const target = {};
    const log = [];
    assign(
        target,
        { a: 1 },
        {
            get b() {
                log.push(Object.keys(target).join());
                return 2;
            },
        }
    );
    expect(log).toEqual(["a"]);
    expect(target).toEqual({ a: 1, b: 2 });
});

test("throws for targets that cannot take the properties", () => {
    const assign = assignThree();
    const frozen = Object.freeze({ a: 1 });
    expect(() => assign(frozen, { a: 2 })).toThrow(TypeError);
    expect(frozen.a).toBe(1);
    const sealed = Object.seal({ a: 1 });
    assign(sealed, { a: 2 });
    expect(sealed.a).toBe(2);
    expect(() => assign(sealed, { b: 1 })).toThrow(TypeError);
    const fixed = Object.preventExtensions({ a: 1 });
    expect(() => assign(fixed, { a: 3 }, { b: 4 })).toThrow(TypeError);
    expect(fixed).toEqual({ a: 3 });
    const readOnly = {};
    Object.defineProperty(readOnly, "a", { value: 1, enumerable: true });
    expect(() => assign(readOnly, { b: 1 }, { a: 2 })).toThrow(TypeError);
    expect(readOnly.b).toBe(1);
    const inheritedReadOnly = Object.create(Object.freeze({ a: 1 }));
    expect(() => assign(inheritedReadOnly, { a: 2 })).toThrow(TypeError);
    expect(Object.keys(inheritedReadOnly)).toEqual([]);
    expectOnlyDeclinesExited(assign);
});

test("proxies run their traps in order", () => {
    const assign = assignThree();
    const log = [];
    const source = new Proxy(
        { a: 1, b: 2 },
        {
            ownKeys(target) {
                log.push("ownKeys");
                return Reflect.ownKeys(target);
            },
            getOwnPropertyDescriptor(target, key) {
                log.push("gopd " + key);
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
            get(target, key) {
                log.push("get " + key);
                return target[key];
            },
        }
    );
    const target = new Proxy(
        {},
        {
            set(target, key, value) {
                log.push("set " + key);
                target[key] = value;
                return true;
            },
        }
    );
    assign(target, { z: 0 }, source);
    expect(log).toEqual(["set z", "ownKeys", "gopd a", "get a", "set a", "gopd b", "get b", "set b"]);
});

test("index keys, primitives, arrays and the target itself", () => {
    const assign = assignThree();
    expect(assign({}, { 1: "b", 0: "a", x: 1 })).toEqual({ 0: "a", 1: "b", x: 1 });
    expect(assign({}, "ab", 1, true)).toEqual({ 0: "a", 1: "b" });
    expect(assign([], [1, 2], { length: 1 })).toEqual([1]);
    const self = { a: 1 };
    expect(assign(self, self, { b: 2 }, self)).toEqual({ a: 1, b: 2 });
    const one = assignOne();
    expect(one(self, self)).toBe(self);
    expect(one({}, [1, 2])).toEqual({ 0: 1, 1: 2 });
    expect(one({}, "ab")).toEqual({ 0: "a", 1: "b" });
    expect(one([], { 0: "x" })).toEqual(["x"]);
    expect(one(5, { a: 1 }).a).toBe(1);
    expect(() => one(null, {})).toThrow(TypeError);
    const getter = {
        a: 1,
        get b() {
            return this.a + 1;
        },
    };
    expect(one({}, getter)).toEqual({ a: 1, b: 2 });
    const log = [];
    const withSetter = {
        set a(value) {
            log.push(value);
        },
    };
    one(withSetter, { a: 3 });
    expect(log).toEqual([3]);
    const inheritedSetter = Object.create(withSetter);
    one(inheritedSetter, { a: 4 });
    expect(log).toEqual([3, 4]);
    expect(() => one(Object.freeze({ a: 1 }), { a: 2 })).toThrow(TypeError);
    expectOnlyDeclinesExited(one);
    expect(assign(5, { a: 1 }).a).toBe(1);
    expect(() => assign(undefined, {})).toThrow(TypeError);
    expectOnlyDeclinesExited(assign);
});

test("object literals have room for the properties that objects like them got", () => {
    const extend = compiled("const o = Object.assign({ roomA: b, roomB: c }, a); o.last = 1; return o;", i => [
        {},
        { x: i, y: 1, z: 2 },
        i,
        { i },
    ]);
    for (let count = 0; count < 24; ++count) {
        const source = {};
        for (let i = 0; i < count; ++i) source["p" + i] = { i };
        const result = extend(undefined, source, count, source);
        expect(Object.keys(result)).toEqual(["roomA", "roomB", ...Object.keys(source), "last"]);
        expect(Object.values(result)).toEqual([count, source, ...Object.values(source), 1]);
    }
    expectFastPathKept(extend);
    const many = compiled("return Object.assign({ manyA: b, manyB: 1 }, a);", i => [{}, Object.assign({}, wide), i]);
    const result = many(undefined, wide, 5);
    expect(Object.keys(result).length).toBe(22);
    expect(Object.values(result)).toEqual([5, 1, ...Object.values(wide)]);
});

test("several sources that change and add properties", () => {
    const merge = compiled(
        "return Object.assign({ type: 1, step: 2, min: b }, a, { value: b, type: c, on: a });",
        i => [{}, { type: "t", id: i, on: 1 }, i, { i }]
    );
    const source = { type: "t", id: { n: 1 }, on: 1 };
    const last = { last: true };
    const result = merge(undefined, source, 1.5, last);
    expect(Object.entries(result)).toEqual([
        ["type", last],
        ["step", 2],
        ["min", 1.5],
        ["id", source.id],
        ["on", source],
        ["value", 1.5],
    ]);
    expect(result.id).toBe(source.id);
    expect(result.type).toBe(last);
    expect(source).toEqual({ type: "t", id: { n: 1 }, on: 1 });
    expectFastPathKept(merge);
});

test("copies change what compiled code took as constant", () => {
    const prototype = { value: 1, other: 2 };
    const object = Object.create(prototype);
    const read = compiled("return a.value;", () => [{}, object]);
    expect(read(undefined, object)).toBe(1);
    const assign = compiled("Object.assign(a, b);", i => [{}, { value: i }, { value: 1, more: 2 }]);
    assign(undefined, prototype, { value: 5, more: 6 });
    expect(read(undefined, object)).toBe(5);
    expect(object.more).toBe(6);
});

test("sources with many or deleted properties", () => {
    const assign = assignThree();
    const many = {};
    for (let i = 0; i < 100; ++i) many["p" + i] = i;
    const deleted = { a: 1, b: 2, c: 3 };
    delete deleted.b;
    const target = assign({}, many, deleted);
    expect(Object.keys(target).length).toBe(102);
    expect(target.p99).toBe(99);
    expect(target.b).toBeUndefined();
    expect(Object.keys(assign({}, deleted))).toEqual(["a", "c"]);
});

test("through Function.prototype.call and as a method of another this value", () => {
    const viaCall = compiled("return Object.assign.call(null, target, a, b);", plain);
    expect(viaCall({}, { a: 1 }, { b: 2 })).toEqual({ a: 1, b: 2 });
    const viaAlias = compiled("const assign = Object.assign; return assign(target, a);", plain);
    expect(viaAlias({}, { c: 3 })).toEqual({ c: 3 });
});
