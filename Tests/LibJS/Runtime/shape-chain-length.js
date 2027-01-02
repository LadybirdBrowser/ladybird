for (const period of [10, 1000]) {
    for (const prototype of [false, true]) {
        const kind = prototype ? "a prototype" : "an object";
        test("replacing properties of " + kind + " from " + period + " names bounds the shape chain", () => {
            const object = {};
            const receiver = prototype ? Object.create(object) : object;
            for (let i = 0; i < 1000; ++i) {
                object["p" + (i % period)] = i;
                if (i >= 5) delete object["p" + ((i - 5) % period)];
            }
            gc();
            expect(shapeChainLength(object)).toBe(1);
            expect(Object.values(object)).toEqual([995, 996, 997, 998, 999]);
            expect(receiver["p" + (999 % period)]).toBe(999);
        });
    }
}

for (const prototype of [false, true]) {
    test("changing enumerability bounds the shape chain of " + (prototype ? "a prototype" : "an object"), () => {
        const object = { x: 1 };
        const receiver = prototype ? Object.create(object) : object;
        for (let i = 0; i < 1000; ++i) Object.defineProperty(object, "x", { enumerable: i % 2 === 1 });
        gc();
        expect(shapeChainLength(object)).toBe(1);
        expect(receiver.x).toBe(1);
    });
}

test("alternating changes of attributes and keys keeps the order and accessors across GC", () => {
    const key = Symbol();
    const object = { a: 1, b: 2, [key]: 3, x: 4 };
    const get = () => 5;
    for (let i = 0; i < 300; ++i) {
        Object.defineProperty(object, "a", i % 2 ? { get } : { value: 1 });
        object["x" + i] = i;
        delete object[i ? "x" + (i - 1) : "x"];
    }
    gc();
    expect(shapeChainLength(object)).toBe(1);
    expect(Reflect.ownKeys(object)).toEqual(["a", "b", "x299", key]);
    expect(Object.getOwnPropertyDescriptor(object, "a")).toEqual({
        get,
        set: undefined,
        enumerable: true,
        configurable: true,
    });
    expect(object.a + object.b + object[key] + object.x299).toBe(309);
});

test("short delete and configure paths stay shared across GC", () => {
    function make() {
        const object = { a: 1, b: 2 };
        delete object.a;
        Object.defineProperty(object, "b", { writable: false });
        return object;
    }
    const kept = make();
    gc();
    expect(haveSameShape(kept, make())).toBeTrue();
});

test("changing a function property preserves its slot after lazy properties materialize", () => {
    function f(a, b) {}
    f.x = 0;
    for (let i = 0; i < 500; ++i) Object.defineProperty(f, "x", { value: i, enumerable: i % 2 === 1 });
    expect(f.length).toBe(2);
    expect(f.name).toBe("f");
    expect(f.prototype.constructor).toBe(f);
    expect(f.x).toBe(499);
    expect(Object.keys(f)).toEqual(["x"]);
});

test("for-in skips deleted properties when a non-extensible object changes shape", () => {
    const object = Object.preventExtensions({ first: 1, second: 2, third: 3 });
    const seen = [];
    for (const key in object) {
        seen.push(key);
        if (key !== "first") continue;
        for (let i = 0; i < 500; ++i) Object.defineProperty(object, "first", { enumerable: i % 2 === 1 });
        delete object.second;
    }
    expect(seen).toEqual(["first", "third"]);
    expect(Reflect.set(object, "second", 4)).toBeFalse();
    Object.seal(object);
    expect(Reflect.deleteProperty(object, "third")).toBeFalse();
    Object.freeze(object);
    expect(Reflect.set(object, "third", 4)).toBeFalse();
    expect(object.third).toBe(3);
});

test("sealing and freezing an object with many properties after changing its prototype", () => {
    for (const change of ["seal", "freeze"]) {
        const object = {};
        for (let i = 0; i < 300; ++i) object["p" + i] = i;
        Object.setPrototypeOf(object, null);
        Object[change](object);
        expect(shapeChainLength(object)).toBeLessThan(10);
        expect(Object.isSealed(object)).toBeTrue();
        expect(Object.isFrozen(object)).toBe(change === "freeze");
        expect(Object.values(object)).toEqual(Array.from({ length: 300 }, (_, i) => i));
    }
});
