test("cached getters get their receiver and see no arguments", () => {
    class Base {
        get self() {
            return this;
        }
        get argumentCount() {
            return arguments.length;
        }
        get viaSuper() {
            return "base";
        }
        get viaArrow() {
            return (() => this.name)();
        }
    }
    class Derived extends Base {
        name = "derived";
        get viaSuper() {
            return super.viaSuper + this.name;
        }
    }
    const object = new Derived();
    for (let i = 0; i < 10; ++i) {
        expect(object.self).toBe(object);
        expect(object.argumentCount).toBe(0);
        expect(object.viaSuper).toBe("basederived");
        expect(object.viaArrow).toBe("derived");
    }
});

test("a cached getter with formal parameters", () => {
    // Only defineProperty() makes a getter that has parameters.
    const object = {};
    Object.defineProperty(object, "value", {
        get(a, b) {
            return [a, b, this === object];
        },
    });
    for (let i = 0; i < 10; ++i) expect(object.value).toEqual([undefined, undefined, true]);
});

test("a cached lookup follows changes of an own getter", () => {
    const read = object => object.value;
    const object = {};
    for (let i = 0; i < 10; ++i) {
        Object.defineProperty(object, "value", { get: () => i, configurable: true });
        for (let j = 0; j < 3; ++j) expect(read(object)).toBe(i);
    }
    Object.defineProperty(object, "value", { get: undefined, configurable: true });
    for (let i = 0; i < 3; ++i) expect(read(object)).toBeUndefined();
});

test("objects of the same shape can have different getter closures", () => {
    function make(offset) {
        return {
            n: 1,
            get value() {
                return this.n++ + offset;
            },
        };
    }
    const read = object => object.value;
    const a = make(10);
    const b = make(20);
    const c = make(30);
    const d = make(40);
    c.extra = d.extra = true;
    for (let i = 1; i <= 10; ++i) {
        expect(read(a)).toBe(i + 10);
        expect(read(b)).toBe(i + 20);
        expect(read(c)).toBe(i + 30);
        expect(read(d)).toBe(i + 40);
    }
});

test("a getter that throws unwinds to the handler around the access", () => {
    const object = {
        get value() {
            throw new Error("from the getter");
        },
    };
    for (let i = 0; i < 10; ++i) {
        let caught = null;
        let local = i;
        try {
            local = object.value;
        } catch (error) {
            caught = error;
        }
        expect(caught.message).toBe("from the getter");
        expect(caught.stack.includes("get value")).toBeTrue();
        expect(local).toBe(i);
    }
});

test("a getter that recurses forever throws", () => {
    const object = {
        get value() {
            return this.value;
        },
    };
    expect(() => object.value).toThrow(InternalError);
    expect(() => object.value).toThrow(InternalError);
});

test("getters that are generators or async functions", () => {
    const object = {};
    Object.defineProperty(object, "generator", {
        get: function* () {
            yield this === object;
        },
    });
    Object.defineProperty(object, "promise", {
        get: async function () {
            return this;
        },
    });
    for (let i = 0; i < 10; ++i) {
        expect(object.generator.next().value).toBeTrue();
        expect(object.promise).toBeInstanceOf(Promise);
    }
});
