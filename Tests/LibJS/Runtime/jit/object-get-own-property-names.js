// Compiled code calls Object.getOwnPropertyNames without a native frame, through a helper that reads the keys of
// objects whose own keys are those of their shape, like the builtin does, and calls the builtin for everything else.

function compiled(warmUp) {
    const f = new Function("object", "return Object.getOwnPropertyNames(object);");
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const plain = i => ({ a: i, b: 2 });

function expectFastPathKept(f) {
    expect(jit.isCompiled(f)).toBe(jit.enabled);
    if (!jit.forcesExits) {
        expect(jit.exitSites(f)).toEqual([]);
        expect(jit.discardCount(f)).toBe(0);
    }
}

test("names of plain objects, in order, with the ones that are not enumerable", () => {
    const names = compiled(plain);
    const object = { z: 1, a: 2 };
    Object.defineProperty(object, "hidden", { value: 3 });
    object[Symbol("s")] = 4;
    expect(names(object)).toEqual(["z", "a", "hidden"]);
    expect(names({})).toEqual([]);
    const result = names({ x: 1 });
    result.push("y");
    expect(names({ x: 1 })).toEqual(["x"]);
    expect(Array.isArray(result)).toBeTrue();
    expect(Object.getPrototypeOf(result)).toBe(Array.prototype);
    class Point {
        constructor() {
            this.x = 1;
            this.y = 2;
        }
    }
    expect(names(new Point())).toEqual(["x", "y"]);
    expect(names(Object.create(null))).toEqual([]);
    expect(names(Object.freeze({ f: 1 }))).toEqual(["f"]);
    expectFastPathKept(names);
});

test("index keys, arrays, functions and other exotic objects", () => {
    const names = compiled(plain);
    expect(names({ b: 1, 1: 2, 0: 3 })).toEqual(["0", "1", "b"]);
    expect(names([1, 2])).toEqual(["0", "1", "length"]);
    expect(names(function f(a) {})).toEqual(["length", "name", "prototype"]);
    expect(names(() => {})).toEqual(["length", "name"]);
    expect(names(new String("ab"))).toEqual(["0", "1", "length"]);
    expect(names("ab")).toEqual(["0", "1", "length"]);
    expect(names(1)).toEqual([]);
    expect(() => names(undefined)).toThrow(TypeError);
    expect(() => names(null)).toThrow(TypeError);
    expect(
        (function () {
            return names(arguments);
        })(1)
    ).toEqual(["0", "length", "callee"]);
    expect(names(new Uint8Array(2))).toEqual(["0", "1"]);
    expectFastPathKept(names);
});

test("proxies run their ownKeys trap", () => {
    const names = compiled(plain);
    const log = [];
    const proxy = new Proxy(
        { a: 1 },
        {
            ownKeys(target) {
                log.push("ownKeys");
                return ["a", "b"];
            },
            getOwnPropertyDescriptor(target, key) {
                log.push("gopd " + key);
                return { value: 1, configurable: true, enumerable: true };
            },
        }
    );
    expect(names(proxy)).toEqual(["a", "b"]);
    expect(log).toEqual(["ownKeys"]);
    expectFastPathKept(names);
});

test("names after properties are added and deleted", () => {
    const names = compiled(plain);
    const object = { a: 1, b: 2, c: 3 };
    expect(names(object)).toEqual(["a", "b", "c"]);
    delete object.b;
    expect(names(object)).toEqual(["a", "c"]);
    object.b = 4;
    expect(names(object)).toEqual(["a", "c", "b"]);
    const many = {};
    for (let i = 0; i < 100; ++i) many["p" + i] = i;
    expect(names(many).length).toBe(100);
    expectFastPathKept(names);
});
