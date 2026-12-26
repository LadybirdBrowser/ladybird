// Deleting the property that an object got last brings back the shape that the object had before.

function createObject() {
    return { a: 1, b: 2, c: 3 };
}

test("a deleted property is gone and can come back", () => {
    const object = createObject();
    for (let i = 0; i < 200; ++i) {
        expect(delete object.c).toBeTrue();
        expect("c" in object).toBeFalse();
        expect(object.c).toBeUndefined();
        expect(Object.keys(object)).toEqual(["a", "b"]);
        object.c = i;
        expect(object.c).toBe(i);
        expect(Object.keys(object)).toEqual(["a", "b", "c"]);
    }
});

test("values written before the deletion stay", () => {
    const object = createObject();
    const read = o => o.a + o.b;
    for (let i = 0; i < 200; ++i) {
        object.a = i;
        object.d = 4;
        object.b = i + 1;
        delete object.d;
        expect(read(object)).toBe(2 * i + 1);
        expect(object.c).toBe(3);
    }
});

test("another key can take the place of the deleted one", () => {
    const object = createObject();
    const other = createObject();
    delete object.c;
    object.d = 5;
    expect(Object.keys(object)).toEqual(["a", "b", "d"]);
    expect(object.c).toBeUndefined();
    expect(other.c).toBe(3);
    expect(other.d).toBeUndefined();
});

test("deleting any property in turn", () => {
    const object = createObject();
    for (let i = 0; i < 50; ++i) {
        for (const key of ["a", "b", "c"]) {
            delete object[key];
            object[key] = i;
            expect(Object.keys(object).at(-1)).toBe(key);
        }
    }
    expect(object).toEqual({ a: 49, b: 49, c: 49 });
});

test("attributes changed after the property was added stay", () => {
    const object = createObject();
    Object.defineProperty(object, "a", { writable: false, enumerable: false });
    delete object.c;
    expect(Object.getOwnPropertyDescriptor(object, "a")).toEqual({
        value: 1,
        writable: false,
        enumerable: false,
        configurable: true,
    });
    expect(Object.keys(object)).toEqual(["b"]);

    const last = createObject();
    Object.defineProperty(last, "c", { enumerable: false });
    delete last.c;
    last.c = 4;
    expect(Object.keys(last)).toEqual(["a", "b", "c"]);
});

test("an object that is not extensible stays so", () => {
    const object = createObject();
    Object.preventExtensions(object);
    expect(delete object.c).toBeTrue();
    expect(Object.isExtensible(object)).toBeFalse();
    object.c = 4;
    expect(object.c).toBeUndefined();
});

test("a changed prototype stays", () => {
    const object = createObject();
    const prototype = { c: "inherited" };
    Object.setPrototypeOf(object, prototype);
    delete object.c;
    expect(Object.getPrototypeOf(object)).toBe(prototype);
    expect(object.c).toBe("inherited");
});

test("properties of a prototype", () => {
    const prototype = { a: 1, b: 2 };
    const object = Object.create(prototype);
    const read = o => o.b;
    for (let i = 0; i < 200; ++i) {
        expect(read(object)).toBe(prototype.b);
        delete prototype.b;
        expect(read(object)).toBeUndefined();
        prototype.b = i;
        expect(read(object)).toBe(i);
    }
});
