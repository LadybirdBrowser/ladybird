// A prototype has a shape that no other object has, which changes in place once the property added last is deleted.

function addAndDelete(object, count) {
    for (let i = 0; i < count; ++i) {
        object.temporary = i;
        if (object.temporary !== i) return false;
        delete object.temporary;
        if (object.temporary !== undefined || "temporary" in object) return false;
    }
    return true;
}

test("adding and deleting a property again and again", () => {
    class Base {
        method() {
            return "method";
        }
    }
    class Derived extends Base {}
    for (const object of [Base.prototype, Derived.prototype, Base, Derived, Math, JSON, Map, Map.prototype]) {
        const keys = Reflect.ownKeys(object);
        expect(addAndDelete(object, 20_000)).toBeTrue();
        expect(Reflect.ownKeys(object)).toEqual(keys);
    }
    expect(new Derived().method()).toBe("method");
    expect(Math.max(1, 2)).toBe(2);
    expect(new Map([[1, 2]]).get(1)).toBe(2);
});

test("objects that inherit from the prototype see every change", () => {
    const prototype = { first: 1 };
    const middle = Object.create(prototype);
    const object = Object.create(middle);
    const get = () => object.temporary;
    const has = () => "temporary" in object;
    for (let i = 0; i < 5000; ++i) {
        const holder = i % 2 ? prototype : middle;
        holder.temporary = i;
        if (get() !== i || !has()) expect().fail("the property is missing");
        delete holder.temporary;
        if (get() !== undefined || has()) expect().fail("the property is still there");
    }
    prototype.temporary = "last";
    expect(get()).toBe("last");
    expect(object.first).toBe(1);
});

test("a prototype that children come to and leave while garbage is collected", () => {
    const prototype = {};
    const kept = [];
    for (let i = 0; i < 1000; ++i) {
        const child = Object.create(prototype);
        const grandchild = Object.create(child);
        child["property" + i] = i;
        if (i % 100 === 0) {
            kept.push(grandchild);
            gc();
        }
    }
    const get = object => object.late;
    for (const object of kept) expect(get(object)).toBeUndefined();
    prototype.late = 1;
    for (const object of kept) expect(get(object)).toBe(1);
    delete prototype.late;
    for (const object of kept) expect(get(object)).toBeUndefined();
});

test("deleting the only and the last properties of a prototype", () => {
    const prototype = { a: 1, b: 2, c: 3 };
    const object = Object.create(prototype);
    delete prototype.c;
    expect(Object.keys(prototype)).toEqual(["a", "b"]);
    delete prototype.a;
    expect([object.a, object.b, object.c]).toEqual([undefined, 2, undefined]);
    delete prototype.b;
    expect(Reflect.ownKeys(prototype)).toEqual([]);
    prototype.a = 4;
    Object.freeze(prototype);
    expect(object.a).toBe(4);
    expect(Object.isFrozen(prototype)).toBeTrue();
});
