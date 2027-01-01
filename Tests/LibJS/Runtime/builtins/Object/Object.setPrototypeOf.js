describe("correct behavior", () => {
    test("length", () => {
        expect(Object.setPrototypeOf).toHaveLength(2);
    });

    test("basic functionality", () => {
        let o = {};
        let p = {};
        expect(Object.setPrototypeOf(o, p)).toBe(o);
        expect(Object.getPrototypeOf(o)).toBe(p);
    });

    test("non-object argument is returned without being coerced to object", () => {
        let o = 42;
        let p = {};
        expect(Object.setPrototypeOf(o, p)).toBe(o);
        expect(Object.getPrototypeOf(o)).toBe(Number.prototype);
    });
});

describe("errors", () => {
    test("prototype must be an object", () => {
        expect(() => {
            Object.setPrototypeOf({}, "foo");
        }).toThrowWithMessage(TypeError, "Prototype must be an object or null");
    });

    test("non-extensible target", () => {
        let o = {};
        let p = {};
        Object.setPrototypeOf(o, p);
        Object.preventExtensions(o);

        expect(() => {
            Object.setPrototypeOf(o, {});
        }).toThrowWithMessage(TypeError, "Object's [[SetPrototypeOf]] method returned false");

        expect(Object.setPrototypeOf(o, p)).toBe(o);
    });

    test("cyclic prototype chain", () => {
        let o = {};
        let p = {};
        Object.setPrototypeOf(o, p);

        expect(() => {
            Object.setPrototypeOf(p, o);
        }).toThrowWithMessage(TypeError, "Object's [[SetPrototypeOf]] method returned false");
    });
});

test("a fresh object cannot be its own prototype", () => {
    const object = {};
    expect(() => Object.setPrototypeOf(object, object)).toThrow(TypeError);
    expect(Object.getPrototypeOf(object)).toBe(Object.prototype);
});

test("cycles are still rejected after changes to an ancestor's shape and prototype", () => {
    const root = {};
    const parent = Object.create(root);
    const child = Object.create(parent);
    for (let i = 0; i < 256; ++i) root["p" + i] = i;
    delete root.p0;
    Object.setPrototypeOf(root, null);
    expect(() => Object.setPrototypeOf(root, child)).toThrow(TypeError);
    expect(Object.getPrototypeOf(root)).toBeNull();
    expect(child.p255).toBe(255);
});
