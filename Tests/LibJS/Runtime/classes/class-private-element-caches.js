// Each access below runs often enough, with the same code, to use what earlier runs remembered.

function makeCounter() {
    return class Counter {
        #count = 0;
        #missing() {
            return "method";
        }
        get #double() {
            return this.#count * 2;
        }
        set #double(value) {
            this.#count = value / 2;
        }
        static read(object) {
            return object.#count;
        }
        static write(object, value) {
            object.#count = value;
        }
        static callMethod(object) {
            return object.#missing();
        }
        static writeMethod(object) {
            object.#missing = 1;
        }
        static readAccessor(object) {
            return object.#double;
        }
        static writeAccessor(object, value) {
            object.#double = value;
        }
    };
}

const readError = "Private field '#count' does not exist on object";

test("fields of objects with the same shape", () => {
    const Counter = makeCounter();
    const objects = [new Counter(), new Counter()];
    for (let i = 0; i < 5; ++i) {
        objects.forEach((object, index) => Counter.write(object, i * 10 + index));
        expect(objects.map(Counter.read)).toEqual([i * 10, i * 10 + 1]);
    }
});

test("fields of objects with different shapes", () => {
    const Counter = makeCounter();
    class WithField extends Counter {
        field = "field";
    }
    const objects = [new Counter(), new WithField()];
    for (let i = 0; i < 12; ++i) {
        const object = new Counter();
        object["property" + i] = i;
        objects.push(object);
    }
    for (let i = 0; i < 5; ++i) {
        objects.forEach((object, index) => Counter.write(object, i * 100 + index));
        expect(objects.map(Counter.read)).toEqual(objects.map((_, index) => i * 100 + index));
    }
    expect(objects[1].field).toBe("field");
});

test("objects without the field", () => {
    const Counter = makeCounter();
    const object = new Counter();
    for (let i = 0; i < 5; ++i) {
        Counter.write(object, i);
        expect(Counter.read(object)).toBe(i);
        for (const other of [{}, [], () => {}, Object.create(object), new Proxy(object, {}), 1, "string"]) {
            expect(() => Counter.read(other)).toThrowWithMessage(TypeError, readError);
            expect(() => Counter.write(other, 1)).toThrowWithMessage(TypeError, readError);
        }
        expect(() => Counter.read(undefined)).toThrow(TypeError);
        expect(() => Counter.write(null, 1)).toThrow(TypeError);
    }
});

test("two evaluations of one class body do not see each other's fields", () => {
    const First = makeCounter();
    const Second = makeCounter();
    const first = new First();
    const second = new Second();
    for (let i = 0; i < 5; ++i) {
        First.write(first, i);
        expect(First.read(first)).toBe(i);
        expect(() => Second.read(first)).toThrowWithMessage(TypeError, readError);
        expect(() => Second.write(first, "wrong")).toThrowWithMessage(TypeError, readError);
        expect(First.read(first)).toBe(i);

        Second.write(second, -i);
        expect(Second.read(second)).toBe(-i);
        expect(() => First.read(second)).toThrowWithMessage(TypeError, readError);
        expect(() => First.write(second, "wrong")).toThrowWithMessage(TypeError, readError);
        expect(Second.read(second)).toBe(-i);
    }
});

test("one object with the fields of two evaluations of a class body", () => {
    function makeStamper(value) {
        class Base {
            constructor(object) {
                return object;
            }
        }
        return class extends Base {
            #field = value;
            static read(object) {
                return object.#field;
            }
            static write(object, value) {
                object.#field = value;
            }
        };
    }
    const First = makeStamper("first");
    const Second = makeStamper("second");
    const object = {};
    new First(object);
    new Second(object);
    for (let i = 0; i < 5; ++i) {
        expect(First.read(object)).toBe(i ? "first" + (i - 1) : "first");
        expect(Second.read(object)).toBe(i ? "second" + (i - 1) : "second");
        First.write(object, "first" + i);
        Second.write(object, "second" + i);
    }
});

test("methods and accessors", () => {
    const Counter = makeCounter();
    const object = new Counter();
    for (let i = 0; i < 5; ++i) {
        expect(Counter.callMethod(object)).toBe("method");
        expect(() => Counter.writeMethod(object)).toThrow(TypeError);
        expect(Counter.callMethod(object)).toBe("method");
        Counter.writeAccessor(object, i * 2);
        expect(Counter.read(object)).toBe(i);
        expect(Counter.readAccessor(object)).toBe(i * 2);
    }
});

test("names of nested classes", () => {
    class Outer {
        #name = "outer";
        #shared = "outer shared";
        makeInner() {
            const outer = this;
            return class Inner {
                #name = "inner";
                read() {
                    return [this.#name, outer.#shared];
                }
                static readName(object) {
                    return object.#name;
                }
            };
        }
        readName() {
            return this.#name;
        }
    }
    const outer = new Outer();
    for (let i = 0; i < 5; ++i) {
        const Inner = outer.makeInner();
        const inner = new Inner();
        expect(inner.read()).toEqual(["inner", "outer shared"]);
        expect(Inner.readName(inner)).toBe("inner");
        expect(() => Inner.readName(outer)).toThrow(TypeError);
        expect(outer.readName()).toBe("outer");
    }
});

test("accesses in code that makes a private environment", () => {
    class Outer {
        #key = "outer";
        static run(object) {
            const before = object.#key;
            class Inner {
                #key = "inner";
                static [object.constructor.keyOf(object)] = 1;
                static read(inner) {
                    return inner.#key;
                }
            }
            object.#key = "changed";
            const after = object.#key;
            object.#key = "outer";
            return [before, Inner.read(new Inner()), after, Object.keys(Inner)[0]];
        }
        static keyOf(object) {
            return object.#key;
        }
    }
    const object = new Outer();
    for (let i = 0; i < 5; ++i) expect(Outer.run(object)).toEqual(["outer", "inner", "changed", "outer"]);
});

test("accesses in direct eval, generators and field initializers", () => {
    class Holder {
        #value = 1;
        copy = this.#value + 1;
        evaluate() {
            return eval("this.#value += 1; this.#value");
        }
        *generate() {
            for (let i = 0; i < 3; ++i) yield (this.#value += 1);
        }
    }
    for (let i = 0; i < 5; ++i) {
        const holder = new Holder();
        expect(holder.copy).toBe(2);
        expect(holder.evaluate()).toBe(2);
        expect([...holder.generate()]).toEqual([3, 4, 5]);
    }
});

test("objects whose properties change in place", () => {
    const Counter = makeCounter();
    const dictionary = new Counter();
    for (let i = 0; i < 200; ++i) dictionary["p" + i] = i;
    for (let i = 0; i < 100; ++i) {
        Counter.write(dictionary, i);
        delete dictionary["p" + i];
        expect(Counter.read(dictionary)).toBe(i);
    }
    expect(dictionary.p199).toBe(199);

    const frozen = new Counter();
    for (let i = 0; i < 5; ++i) {
        Counter.write(frozen, i);
        Object.freeze(frozen);
        expect(Counter.read(frozen)).toBe(i);
    }
});

test("fields of the global object", () => {
    class Base {
        constructor(object) {
            return object;
        }
    }
    class Stamper extends Base {
        #field = 0;
        static bump() {
            return (globalThis.#field += 1);
        }
    }
    new Stamper(globalThis);
    for (let i = 1; i < 10; ++i) expect(Stamper.bump()).toBe(i);
});

test("classes and objects that were collected", () => {
    const source = makeCounter();
    for (let i = 0; i < 20; ++i) {
        const Counter = makeCounter();
        const object = new Counter();
        for (let j = 0; j < 3; ++j) {
            Counter.write(object, j);
            expect(Counter.read(object)).toBe(j);
        }
        expect(() => Counter.read(new source())).toThrowWithMessage(TypeError, readError);
        gc();
        expect(Counter.read(object)).toBe(2);
    }
});
