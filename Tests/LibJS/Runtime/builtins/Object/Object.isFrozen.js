test("length is 1", () => {
    expect(Object.isFrozen).toHaveLength(1);
});

describe("normal behavior", () => {
    test("returns true for non-object argument", () => {
        expect(Object.isFrozen(42)).toBeTrue();
        expect(Object.isFrozen("foobar")).toBeTrue();
    });

    test("returns false for regular object", () => {
        const o = { foo: "bar" };
        expect(Object.isFrozen(o)).toBeFalse();
    });

    test("returns true for frozen object", () => {
        const o = { foo: "bar" };
        Object.freeze(o);
        expect(Object.isFrozen(o)).toBeTrue();
    });

    test("returns true for non-extensible empty object", () => {
        const o = {};
        Object.preventExtensions(o);
        expect(Object.isFrozen(o)).toBeTrue();
    });
});

describe("objects of every kind", () => {
    test("non-extensible objects with writable or configurable properties", () => {
        const configurable = Object.preventExtensions({ a: 1 });
        expect(Object.isFrozen(configurable)).toBeFalse();
        const writable = { a: 1 };
        Object.defineProperty(writable, "a", { configurable: false });
        Object.preventExtensions(writable);
        expect(Object.isFrozen(writable)).toBeFalse();
        Object.defineProperty(writable, "a", { writable: false });
        expect(Object.isFrozen(writable)).toBeTrue();
    });

    test("accessors need not be writable", () => {
        const object = Object.freeze({
            get a() {
                return 1;
            },
            set a(value) {},
        });
        expect(Object.isFrozen(object)).toBeTrue();
    });

    test("private elements are no properties", () => {
        class C {
            #field = 1;
        }
        expect(Object.isFrozen(Object.preventExtensions(new C()))).toBeTrue();
    });

    test("arrays, functions and dictionaries", () => {
        expect(Object.isFrozen(Object.freeze([1, 2]))).toBeTrue();
        expect(Object.isFrozen(Object.preventExtensions([1, 2]))).toBeFalse();
        expect(Object.isFrozen(Object.seal([1, 2]))).toBeFalse();
        expect(Object.isFrozen(Object.freeze(function () {}))).toBeTrue();
        expect(Object.isFrozen(Object.preventExtensions(function () {}))).toBeFalse();
        const dictionary = {};
        for (let i = 0; i < 100; ++i) dictionary["p" + i] = i;
        for (let i = 0; i < 90; ++i) delete dictionary["p" + i];
        expect(Object.isFrozen(Object.preventExtensions(dictionary))).toBeFalse();
        expect(Object.isFrozen(Object.freeze(dictionary))).toBeTrue();
    });

    test("proxies run their traps", () => {
        const log = [];
        const proxy = new Proxy(Object.preventExtensions({ a: 1 }), {
            isExtensible(target) {
                log.push("isExtensible");
                return Reflect.isExtensible(target);
            },
            ownKeys(target) {
                log.push("ownKeys");
                return Reflect.ownKeys(target);
            },
            getOwnPropertyDescriptor(target, key) {
                log.push("getOwnPropertyDescriptor " + key);
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
        });
        expect(Object.isFrozen(proxy)).toBeFalse();
        expect(log).toEqual(["isExtensible", "ownKeys", "getOwnPropertyDescriptor a"]);
    });
});

test("frozen and sealed checks include indices and the writable array length", () => {
    const array = [1, , 3];
    Object.preventExtensions(array);
    expect(Object.isSealed(array)).toBeFalse();
    expect(Object.isFrozen(array)).toBeFalse();
    Object.defineProperty(array, 0, { writable: false, configurable: false });
    expect(Object.isSealed(array)).toBeFalse();
    Object.defineProperty(array, 2, { writable: false, configurable: false });
    expect(Object.isSealed(array)).toBeTrue();
    expect(Object.isFrozen(array)).toBeFalse();
    Object.defineProperty(array, "length", { writable: false });
    expect(Object.isFrozen(array)).toBeTrue();
    const empty = Object.preventExtensions(Array(10));
    expect(Object.isSealed(empty)).toBeTrue();
    expect(Object.isFrozen(empty)).toBeFalse();
    const object = Object.preventExtensions({ 0: 1 });
    expect(Object.isSealed(object)).toBeFalse();
    delete object[0];
    expect(Object.isFrozen(object)).toBeTrue();
});
