// Compiled code calls Object.getOwnPropertyDescriptor without a native frame, through a helper that reads the property
// with the ordinary [[GetOwnProperty]] and makes the descriptor object with a shape the realm has made, and calls the
// builtin for everything else. Every case must give what the builtin gives, and the compiled code must keep its fast
// path after such a call.

function compiled() {
    const f = new Function("object", "key", "return Object.getOwnPropertyDescriptor(object, key);");
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) {
        f({ a: i }, "a");
        f({ get a() {} }, "a");
    }
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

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

function getter() {
    return 1;
}

test("data and accessor properties of ordinary objects", () => {
    const describe = compiled();
    const object = { a: 1, get b() {}, set c(value) {} };
    Object.defineProperty(object, "hidden", { value: 2, writable: false, configurable: true });
    Object.defineProperty(object, "pair", { get: getter, set: getter, enumerable: true });
    expect(describe(object, "a")).toEqual({ value: 1, writable: true, enumerable: true, configurable: true });
    expect(describe(object, "hidden")).toEqual({ value: 2, writable: false, enumerable: false, configurable: true });
    const b = describe(object, "b");
    expect(Object.keys(b)).toEqual(["get", "set", "enumerable", "configurable"]);
    expect(b.set).toBeUndefined();
    const pair = describe(object, "pair");
    expect(pair.get).toBe(getter);
    expect(pair.set).toBe(getter);
    expect(pair.configurable).toBeFalse();
    expect(describe(object, "missing")).toBeUndefined();
    expect(describe(object, "toString")).toBeUndefined();
    const first = describe(object, "a");
    expect(first).not.toBe(describe(object, "a"));
    first.value = 5;
    expect(object.a).toBe(1);
    expect(Object.getPrototypeOf(first)).toBe(Object.prototype);
    expectFastPathKept(describe);
});

test("other keys", () => {
    const describe = compiled();
    const symbol = Symbol("s");
    const object = { [symbol]: 1, 0: "zero", 1.5: "fraction" };
    expect(describe(object, symbol).value).toBe(1);
    expect(describe(object, 0).value).toBe("zero");
    expect(describe(object, "0").value).toBe("zero");
    expect(describe(object, 1.5).value).toBe("fraction");
    expect(describe(object, undefined)).toBeUndefined();
    expect(describe({ null: 1 }, null).value).toBe(1);
    expect(describe({ true: 2 }, true).value).toBe(2);
    expect(describe({ 10: 3 }, 10n).value).toBe(3);
    expect(describe(Object.freeze({ a: 1 }), "a")).toEqual({
        value: 1,
        writable: false,
        enumerable: true,
        configurable: false,
    });
    expectFastPathKept(describe);
    const log = [];
    const key = {
        toString() {
            log.push("toString");
            return "0";
        },
    };
    expect(describe(object, key).value).toBe("zero");
    expect(log).toEqual(["toString"]);
    expect(describe(object, "0").value).toBe("zero");
    expectOnlyDeclinesExited(describe);
});

test("arrays, functions, strings, proxies and primitives", () => {
    const describe = compiled();
    expect(describe([1, 2], "length")).toEqual({ value: 2, writable: true, enumerable: false, configurable: false });
    expect(describe([1, 2], 1).value).toBe(2);
    function named() {}
    expect(describe(named, "name").value).toBe("named");
    expect(describe(Math, "max").writable).toBeTrue();
    expect(describe("ab", 1)).toEqual({ value: "b", writable: false, enumerable: true, configurable: false });
    expect(describe(1, "a")).toBeUndefined();
    expect(() => describe(null, "a")).toThrow(TypeError);
    const log = [];
    const proxy = new Proxy(
        { a: 1 },
        {
            getOwnPropertyDescriptor(target, key) {
                log.push(key);
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
        }
    );
    expect(describe(proxy, "a").value).toBe(1);
    expect(log).toEqual(["a"]);
    expectOnlyDeclinesExited(describe);
});

test("keys of arrays, functions and errors that they answer like ordinary objects", () => {
    const describe = compiled();
    const symbol = Symbol("s");
    const array = [1, 2];
    array.named = "n";
    array[symbol] = "s";
    expect(describe(array, "named")).toEqual({ value: "n", writable: true, enumerable: true, configurable: true });
    expect(describe(array, symbol).value).toBe("s");
    expect(describe(array, "missing")).toBeUndefined();
    expect(describe(Object.freeze([1]), "missing")).toBeUndefined();
    function f() {}
    f.extra = 3;
    expect(describe(f, "extra").value).toBe(3);
    expect(describe(f, "missing")).toBeUndefined();
    const arrow = () => {};
    expect(describe(arrow, "missing")).toBeUndefined();
    const error = new TypeError("message");
    expect(describe(error, "message")).toEqual({
        value: "message",
        writable: true,
        enumerable: false,
        configurable: true,
    });
    expect(describe(error, "missing")).toBeUndefined();
    expectFastPathKept(describe);
    expect(describe(array, "length").value).toBe(2);
    expect(describe(array, 1).value).toBe(2);
    expect(describe(array, "1").value).toBe(2);
    expect(describe(f, "length").value).toBe(0);
    expect(describe(arrow, "name").value).toBe("arrow");
    expectOnlyDeclinesExited(describe);
});

test("native accessors whose functions were not made yet", () => {
    const describe = compiled();
    // NB: The functions of the legacy static accessors of RegExp are made the first time something asks for them. The
    //     others are on prototypes whose native methods are made lazily too.
    const typedArrayPrototype = Object.getPrototypeOf(Int8Array.prototype);
    const cases = [
        [RegExp, "input"],
        [RegExp, "lastMatch"],
        [Map.prototype, "size"],
        [RegExp.prototype, "flags"],
        [Symbol.prototype, "description"],
        [typedArrayPrototype, "length"],
    ];
    for (const [object, key] of cases) {
        const descriptor = describe(object, key);
        const later = Object.getOwnPropertyDescriptor(object, key);
        expect(typeof descriptor.get).toBe("function");
        expect(descriptor.get).toBe(later.get);
        expect(descriptor.get).toBe(object.__lookupGetter__(key));
        expect(descriptor.set).toBe(later.set);
        expect(descriptor).toEqual(later);
        expect(describe(object, key).get).toBe(later.get);
    }
    /abc/.test("xabcx");
    expect(describe(RegExp, "lastMatch").get.call(RegExp)).toBe("abc");
    expectOnlyDeclinesExited(describe);
});
