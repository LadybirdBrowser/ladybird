// Compiled code calls Object.defineProperty and Reflect.defineProperty without a native frame, through helpers that
// read the fields of the attributes and define the property with the steps of the builtins where that runs no code,
// and call the builtins for everything else. Every case must give what the builtins give, in the same order of
// observable steps, and the compiled code must keep its fast path after such a call.

function compiled(source) {
    const f = new Function("target", "key", "attributes", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f({}, "x", { value: i, writable: true, enumerable: true, configurable: true });
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}
const objectDefiner = () => compiled("return Object.defineProperty(target, key, attributes);");
const reflectDefiner = () => compiled("return Reflect.defineProperty(target, key, attributes);");

function expectFastPathKept(f) {
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) {
        expect(jit.exitSites(f)).toEqual([]);
        expect(jit.discardCount(f)).toBe(0);
    }
}

function getter() {
    return 7;
}
function setter(value) {
    this.stored = value;
}

test("defines data and accessor properties", () => {
    const define = objectDefiner();
    const reflect = reflectDefiner();
    const object = {};
    expect(define(object, "a", { value: 1, enumerable: true })).toBe(object);
    expect(Object.getOwnPropertyDescriptor(object, "a")).toEqual({
        value: 1,
        writable: false,
        enumerable: true,
        configurable: false,
    });
    define(object, "b", { get: getter, set: setter, configurable: true });
    expect(object.b).toBe(7);
    object.b = 3;
    expect(object.stored).toBe(3);
    const descriptor = Object.getOwnPropertyDescriptor(object, "b");
    expect(descriptor.get).toBe(getter);
    expect(descriptor.enumerable).toBeFalse();
    expect(reflect(object, "c", { value: 2, writable: true, configurable: true })).toBeTrue();
    expect(reflect(object, "c", { value: 4 })).toBeTrue();
    expect(object.c).toBe(4);
    expect(reflect(object, "c", { get: getter })).toBeTrue();
    expect(object.c).toBe(7);
    expect(reflect(object, "d", {})).toBeTrue();
    expect(Object.getOwnPropertyDescriptor(object, "d")).toEqual({
        value: undefined,
        writable: false,
        enumerable: false,
        configurable: false,
    });
    expect(Object.keys(object)).toEqual(["a", "stored"]);
    const symbol = Symbol("s");
    define(object, symbol, { value: 5, enumerable: true });
    expect(object[symbol]).toBe(5);
    expectFastPathKept(define);
    expectFastPathKept(reflect);
});

test("fails like the builtins for properties that cannot change", () => {
    const define = objectDefiner();
    const reflect = reflectDefiner();
    const frozen = Object.freeze({ a: 1 });
    expect(() => define(frozen, "a", { value: 2 })).toThrow(TypeError);
    expect(reflect(frozen, "a", { value: 2 })).toBeFalse();
    expect(reflect(frozen, "a", { value: 1 })).toBeTrue();
    expect(reflect(frozen, "b", { value: 1 })).toBeFalse();
    expect(frozen.b).toBeUndefined();
    const fixed = Object.preventExtensions({ a: 1 });
    expect(() => define(fixed, "b", { value: 1 })).toThrow(TypeError);
    expect(reflect(fixed, "a", { value: 3 })).toBeTrue();
    expect(fixed.a).toBe(3);
    const sealed = Object.seal({ a: 1 });
    expect(reflect(sealed, "a", { enumerable: false })).toBeFalse();
    expect(reflect(sealed, "a", { value: 5 })).toBeTrue();
    expect(() => define({}, "x", { get: 1 })).toThrow(TypeError);
    expect(() => reflect({}, "x", { set: "no" })).toThrow(TypeError);
    expect(() => define({}, "x", { get: getter, value: 1 })).toThrow(TypeError);
    expect(() => reflect({}, "x", { set: setter, writable: true })).toThrow(TypeError);
    expect(() => define(1, "x", {})).toThrow(TypeError);
    expect(() => reflect(undefined, "x", {})).toThrow(TypeError);
    expect(() => define({}, "x", 1)).toThrow(TypeError);
    expectFastPathKept(define);
    expectFastPathKept(reflect);
});

test("reads the fields of the attributes in order, also inherited ones and getters", () => {
    const define = objectDefiner();
    const log = [];
    const attributes = {};
    for (const field of ["set", "get", "writable", "value", "configurable", "enumerable"]) {
        Object.defineProperty(attributes, field, {
            get() {
                log.push(field);
                return field === "value" ? 1 : field === "get" || field === "set" ? undefined : true;
            },
            enumerable: true,
        });
    }
    expect(() => define({}, "x", attributes)).toThrow(TypeError);
    expect(log).toEqual(["enumerable", "configurable", "value", "writable", "get", "set"]);
    const inherited = Object.create({ value: 9, enumerable: true });
    inherited.writable = true;
    const object = define({}, "y", inherited);
    expect(Object.getOwnPropertyDescriptor(object, "y")).toEqual({
        value: 9,
        writable: true,
        enumerable: true,
        configurable: false,
    });
    const proxyLog = [];
    const proxy = new Proxy(
        { value: 3 },
        {
            has(target, key) {
                proxyLog.push("has " + key);
                return key in target;
            },
            get(target, key) {
                proxyLog.push("get " + key);
                return target[key];
            },
        }
    );
    expect(define({}, "z", proxy).z).toBe(3);
    expect(proxyLog).toEqual([
        "has enumerable",
        "has configurable",
        "has value",
        "get value",
        "has writable",
        "has get",
        "has set",
    ]);
    expect(define({}, "n", Object.create(null)).hasOwnProperty("n")).toBeTrue();
    expectFastPathKept(define);
});

test("index keys, other key types, arrays, functions and proxies", () => {
    const define = objectDefiner();
    const reflect = reflectDefiner();
    const object = define({}, "0", { value: "zero", enumerable: true });
    expect(Object.keys(object)).toEqual(["0"]);
    expect(define({}, 1, { value: "one" })[1]).toBe("one");
    const keyed = define({}, { toString: () => "converted" }, { value: 2 });
    expect(keyed.converted).toBe(2);
    const array = [1, 2];
    expect(reflect(array, "length", { value: 1 })).toBeTrue();
    expect(array).toEqual([1]);
    expect(() => reflect(array, "length", { value: -1 })).toThrow(RangeError);
    expect(() => define(array, "length", { value: -1 })).toThrow(RangeError);
    define(array, "5", { value: 6, writable: true, enumerable: true, configurable: true });
    expect(array.length).toBe(6);
    function f() {}
    expect(reflect(f, "name", { value: "renamed" })).toBeTrue();
    expect(f.name).toBe("renamed");
    expect(reflect(f, "extra", { value: 1 })).toBeTrue();
    const log = [];
    const target = new Proxy(
        {},
        {
            defineProperty(target, key, descriptor) {
                log.push("define " + key + " " + JSON.stringify(descriptor));
                return Reflect.defineProperty(target, key, descriptor);
            },
        }
    );
    expect(reflect(target, "p", { value: 1, enumerable: true })).toBeTrue();
    expect(log).toEqual(['define p {"value":1,"enumerable":true}']);
    const typed = new Uint8Array(2);
    expect(reflect(typed, "1", { value: 300 })).toBeTrue();
    expect(typed[1]).toBe(44);
    expect(reflect(typed, "5", { value: 1 })).toBeFalse();
    expect(define(globalThis, "definedOnGlobal", { value: 11, configurable: true }) === globalThis).toBeTrue();
    expect(globalThis.definedOnGlobal).toBe(11);
    delete globalThis.definedOnGlobal;
    expectFastPathKept(define);
    expectFastPathKept(reflect);
});

test("keys of arrays, functions and errors that they answer like ordinary objects", () => {
    const define = objectDefiner();
    const reflect = reflectDefiner();
    const symbol = Symbol("s");
    const array = [1, 2];
    expect(define(array, "named", { value: "n", enumerable: true })).toBe(array);
    expect(reflect(array, symbol, { get: getter })).toBeTrue();
    expect(array.named).toBe("n");
    expect(array[symbol]).toBe(7);
    expect(array.length).toBe(2);
    expect(Object.keys(array)).toEqual(["0", "1", "named"]);
    expect(reflect(array, "named", { value: "changed" })).toBeFalse();
    expect(() => define(array, "named", { value: "changed" })).toThrow(TypeError);
    const frozen = Object.freeze([1]);
    expect(reflect(frozen, "added", { value: 1 })).toBeFalse();
    expect(() => define(frozen, "added", { value: 1 })).toThrow(TypeError);
    function f() {}
    expect(define(f, "extra", { value: 1, writable: true })).toBe(f);
    expect(f.extra).toBe(1);
    expect(reflect(f, "extra", { value: 2 })).toBeTrue();
    expect(f.extra).toBe(2);
    const arrow = () => {};
    expect(reflect(arrow, symbol, { value: 3 })).toBeTrue();
    expect(arrow[symbol]).toBe(3);
    const error = new TypeError("message");
    expect(reflect(error, "code", { value: 4, enumerable: true })).toBeTrue();
    expect(reflect(error, "message", { value: "changed" })).toBeTrue();
    expect(error.message).toBe("changed");
    expect(Object.keys(error)).toEqual(["code"]);
    expect(reflect(Object.preventExtensions(new Error()), "code", { value: 1 })).toBeFalse();
    expect(define(array, "length", { value: 1 })).toBe(array);
    expect(array).toEqual([1]);
    expect(reflect(f, "length", { value: 5 })).toBeTrue();
    expect(f.length).toBe(5);
    expectFastPathKept(define);
    expectFastPathKept(reflect);
});

test("fields inherited from a changed Object.prototype", () => {
    const define = objectDefiner();
    Object.prototype.get = getter;
    try {
        const object = define({}, "x", {});
        expect(object.x).toBe(7);
        expect(() => define({}, "y", { value: 1 })).toThrow(TypeError);
    } finally {
        delete Object.prototype.get;
    }
    expect(define({}, "z", { value: 1 }).z).toBe(1);
});

test("native accessors whose functions were not made yet", () => {
    const reflectDefine = reflectDefiner();
    const objectDefine = objectDefiner();
    // NB: The functions of the legacy static accessors of RegExp are made the first time something asks for them.
    expect(reflectDefine(RegExp, "lastParen", { enumerable: false })).toBeTrue();
    const lastParen = Object.getOwnPropertyDescriptor(RegExp, "lastParen");
    expect(typeof lastParen.get).toBe("function");
    expect(lastParen.set).toBeUndefined();
    expect(reflectDefine(RegExp, "lastParen", { get: lastParen.get })).toBeTrue();
    expect(Object.getOwnPropertyDescriptor(RegExp, "lastParen")).toEqual(lastParen);

    expect(objectDefine(RegExp, "leftContext", { configurable: true })).toBe(RegExp);
    const leftContext = Object.getOwnPropertyDescriptor(RegExp, "leftContext");
    expect(leftContext.get).toBe(RegExp.__lookupGetter__("leftContext"));
    /b(c)/.test("abcd");
    expect(RegExp.leftContext).toBe("a");
    expect(RegExp.lastParen).toBe("c");
    expectFastPathKept(reflectDefine);
    expectFastPathKept(objectDefine);
});

test("literal data descriptors observe fields added to Object.prototype after compilation", () => {
    function define(value) {
        return Object.defineProperty({}, "x", { value });
    }
    jit.prepare(define);
    for (let i = 0; i < 10; ++i) define(i);
    expect(jit.compile(define)).toBe(jit.enabled);
    expect(define(33).x).toBe(33);

    let error;
    Object.defineProperty(Object.prototype, "get", { value: getter, configurable: true });
    try {
        define(1);
    } catch (e) {
        error = e;
    } finally {
        delete Object.prototype.get;
    }
    expect(error instanceof TypeError).toBeTrue();
});

test("defining a literal property uses the last values of all descriptor fields", () => {
    function define(value, writable) {
        const descriptor = { value: 0, writable: true };
        descriptor.writable = writable;
        descriptor.value = value;
        const object = {};
        Reflect.defineProperty(object, "__proto__", descriptor);
        return object;
    }
    jit.prepare(define);
    for (let i = 0; i < 10; ++i) define(i, true);
    expect(jit.compile(define)).toBe(jit.enabled);
    for (const writable of [false, true]) {
        const object = define(123, writable);
        expect(Object.getPrototypeOf(object)).toBe(Object.prototype);
        expect(Object.getOwnPropertyDescriptor(object, "__proto__")).toEqual({
            value: 123,
            writable,
            enumerable: false,
            configurable: false,
        });
    }
});

test("defining a property of a nonempty literal preserves unspecified attributes and values", () => {
    function define(value) {
        const updated = Object.defineProperty({ x: 0, y: 1 }, "y", { value });
        const unchanged = Object.defineProperty({ x: value }, "x", { enumerable: true });
        const extended = Object.defineProperty({ y: 1 }, "x", { value });
        return [updated, unchanged, extended];
    }
    jit.prepare(define);
    for (let i = 0; i < 10; ++i) define(i);
    expect(jit.compile(define)).toBe(jit.enabled);
    const value = {};
    const [updated, unchanged, extended] = define(value);
    const expected = { value, writable: true, enumerable: true, configurable: true };
    expect(Object.getOwnPropertyDescriptor(updated, "y")).toEqual(expected);
    expect(updated.x).toBe(0);
    expect(Object.getOwnPropertyDescriptor(unchanged, "x")).toEqual(expected);
    expect(Object.getOwnPropertyDescriptor(extended, "x")).toEqual({
        value,
        writable: false,
        enumerable: false,
        configurable: false,
    });
    expect(extended.y).toBe(1);
});
