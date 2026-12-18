// NB: Each case runs many times so that the fast paths of the interpreter and the JIT take over from the slow ones.
const ITERATIONS = 500;

function repeat(callback) {
    for (let i = 0; i < ITERATIONS; i++) callback(i);
}

class ReturnsItsArgument {
    constructor(object) {
        return object;
    }
}

describe("when fields are defined", () => {
    test("before the parameters of a base constructor are evaluated", () => {
        let seen;
        class A {
            x = 1;
            y = this.x + 1;
            constructor(a = (seen = Object.keys(this).join()), { b } = { b: this.y }) {
                this.b = b;
            }
        }
        repeat(() => {
            seen = undefined;
            expect(new A().b).toBe(2);
            expect(seen).toBe("x,y");
        });
    });

    test("before the arguments object of a base constructor is used", () => {
        class A {
            x = [];
            constructor() {
                this.count = arguments.length;
                this.first = arguments[0];
            }
        }
        repeat(i => {
            const a = new A(i, 2, 3);
            expect(a.count).toBe(3);
            expect(a.first).toBe(i);
            expect(a.x).toHaveLength(0);
        });
    });

    test("in order, each seeing the ones before it", () => {
        class A {
            a = Object.keys(this).join();
            b = Object.keys(this).join();
            c = 1;
            d = Object.keys(this).join();
        }
        class B extends A {
            e = Object.keys(this).join();
            f = Object.keys(this).join();
        }
        repeat(() => {
            const b = new B();
            expect([b.a, b.b, b.d, b.e, b.f]).toEqual(["", "a", "a,b,c", "a,b,c,d", "a,b,c,d,e"]);
        });
    });

    test("outside the try statements of a base constructor and inside those of a derived one", () => {
        let throws = false;
        function value() {
            if (throws) throw new RangeError("from an initializer");
            return 1;
        }
        class A {
            x = value();
            constructor() {
                try {
                    this.caught = false;
                } catch {
                    this.caught = true;
                }
            }
        }
        class B extends Object {
            x = value();
            constructor() {
                let caught = false;
                try {
                    super();
                } catch {
                    caught = true;
                }
                this.caught = caught;
                this.keys = Object.keys(this).join();
            }
        }
        repeat(i => {
            throws = i % 50 === 49;
            if (throws) expect(() => new A()).toThrowWithMessage(RangeError, "from an initializer");
            else expect(new A().caught).toBeFalse();
            const b = new B();
            expect(b.caught).toBe(throws);
            expect(b.keys).toBe(throws ? "caught" : "x,caught");
        });
    });
});

describe("constructors that do not mention this", () => {
    test("with and without a constructor of their own", () => {
        class NoConstructor {
            x = 1;
            #y = 2;
            y() {
                return this.#y;
            }
        }
        class OnlyParameters {
            x = 1;
            #y = 2;
            constructor(a) {}
            y() {
                return this.#y;
            }
        }
        class B {
            z = 3;
        }
        repeat(() => {
            for (const A of [NoConstructor, OnlyParameters]) {
                const a = new A();
                expect(a.x).toBe(1);
                expect(a.y()).toBe(2);

                const b = Reflect.construct(A, [], B);
                expect(Object.getPrototypeOf(b)).toBe(B.prototype);
                expect(Object.keys(b)).toEqual(["x"]);
                expect(A.prototype.y.call(b)).toBe(2);
            }
        });
    });

    test("returning another object", () => {
        const object = {};
        class A {
            x = 1;
            constructor() {
                return object;
            }
        }
        repeat(() => expect(new A()).toBe(object));
        expect(Object.keys(object)).toHaveLength(0);
    });
});

describe("what a field is defined on", () => {
    test("an object that an initializer made non-extensible", () => {
        let prevents = false;
        class A {
            x = prevents && Object.preventExtensions(this);
            y = 1;
        }
        class B {
            x = prevents && Object.preventExtensions(this);
            #y = 1;
        }
        repeat(i => {
            prevents = i % 50 === 49;
            if (prevents) {
                expect(() => new A()).toThrow(TypeError);
                expect(() => new B()).toThrow(TypeError);
            } else {
                expect(new A().y).toBe(1);
                expect(new B().x).toBeFalse();
            }
        });
    });

    test("an object whose shape an initializer changed", () => {
        let i = 0;
        class A {
            x = i % 3 === 0 ? (this.extra = 1) : 2;
            y = i % 5 === 0 ? delete this.x : 3;
            z = 4;
        }
        for (; i < ITERATIONS; ++i) {
            const keys = [...(i % 3 === 0 ? ["extra"] : []), ...(i % 5 === 0 ? [] : ["x"]), "y", "z"];
            expect(Object.keys(new A())).toEqual(keys);
        }
    });

    test("a Proxy, whose traps run in the order of the fields", () => {
        class A extends ReturnsItsArgument {
            a = 1;
            b = Math.max(1, 2);
            #c = 3;
        }
        repeat(i => {
            if (i % 50 !== 49) {
                expect(Object.keys(new A({}))).toEqual(["a", "b"]);
                return;
            }
            const log = [];
            new A(
                new Proxy(
                    {},
                    {
                        defineProperty(target, key, descriptor) {
                            log.push(key, descriptor.value);
                            return Reflect.defineProperty(target, key, descriptor);
                        },
                    }
                )
            );
            expect(log).toEqual(["a", 1, "b", 2]);
        });
    });

    test("exotic, frozen and partly non-configurable objects", () => {
        class A extends ReturnsItsArgument {
            length = 0;
        }
        repeat(i => {
            expect(new A({}).length).toBe(0);
            if (i % 50 !== 49) return;
            expect(() => new A([1])).toThrow(TypeError);
            expect(() => new A(Object("ab"))).toThrow(TypeError);
            expect(() => new A(Object.freeze({}))).toThrow(TypeError);
            expect(() => new A(Object.freeze({ length: 0 }))).toThrow(TypeError);
            expect(() => new A(Object.defineProperty({}, "length", { value: 1 }))).toThrow(TypeError);
            expect(new A({ length: 1 }).length).toBe(0);
        });
    });

    test("an accessor or a non-enumerable property the object has", () => {
        class A extends ReturnsItsArgument {
            x = 1;
        }
        repeat(() => {
            const object = new A({
                get x() {
                    return 2;
                },
            });
            const descriptor = { value: 1, writable: true, enumerable: true, configurable: true };
            expect(Object.getOwnPropertyDescriptor(object, "x")).toEqual(descriptor);
            const other = new A(Object.defineProperty({}, "x", { value: 2, configurable: true }));
            expect(Object.getOwnPropertyDescriptor(other, "x")).toEqual(descriptor);
        });
    });

    test("a property of the same name in the prototype chain", () => {
        let calls = 0;
        class Parent {
            set x(value) {
                ++calls;
            }
            set y(value) {
                ++calls;
            }
        }
        Object.defineProperty(Parent.prototype, "z", { value: 0, writable: false });
        class A extends Parent {
            x = 1;
            y = String(2);
            z = 3;
        }
        repeat(() => {
            const a = new A();
            expect([a.x, a.y, a.z]).toEqual([1, "2", 3]);
            expect(Object.keys(a)).toEqual(["x", "y", "z"]);
        });
        expect(calls).toBe(0);
    });
});

describe("names", () => {
    test("the same name twice", () => {
        class A {
            x = 1;
            y = this.x;
            x = [2];
            z = this.x[0];
            x = 3;
        }
        repeat(() => {
            const a = new A();
            expect([a.x, a.y, a.z]).toEqual([3, 1, 2]);
            expect(Object.keys(a)).toEqual(["x", "y", "z"]);
        });
    });

    test("array indices, symbols and __proto__", () => {
        const symbol = Symbol();
        class A {
            b = 1;
            2 = 2;
            [symbol] = 3;
            0 = 4;
            __proto__ = 5;
        }
        repeat(() => {
            const a = new A();
            expect(Reflect.ownKeys(a)).toEqual(["0", "2", "b", "__proto__", symbol]);
            expect([a[0], a[2], a.b, a[symbol], a.__proto__]).toEqual([4, 2, 1, 3, 5]);
            expect(Object.getPrototypeOf(a)).toBe(A.prototype);
        });
    });

    test("computed names that each evaluation of the class has its own of", () => {
        const prototype = {};
        function makeClass(key) {
            return class extends ReturnsItsArgument {
                [key] = key;
                [key + "2"] = 2;
                last = 3;
            };
        }
        repeat(i => {
            const key = `key${i % 7}`;
            const object = new (makeClass(key))(Object.create(prototype));
            expect(Object.keys(object)).toEqual([key, key + "2", "last"]);
            expect(object[key]).toBe(key);
        });
    });

    test("private names that each evaluation of the class has its own of", () => {
        function makeClass() {
            return class extends ReturnsItsArgument {
                #x = 1;
                #m() {
                    return 2;
                }
                static read(object) {
                    return object.#x + object.#m();
                }
                static has(object) {
                    return #x in object && #m in object;
                }
            };
        }
        const classes = [makeClass(), makeClass(), makeClass()];
        repeat(i => {
            const A = classes[i % 3];
            const other = classes[(i + 1) % 3];
            const object = new A({});
            expect(A.read(object)).toBe(3);
            expect(other.has(object)).toBeFalse();
            expect(() => other.read(object)).toThrow(TypeError);
            new other(object);
            expect(other.read(object)).toBe(3);
            expect(() => new A(object)).toThrow(TypeError);
        });
    });
});

describe("private elements", () => {
    test("initializers see private methods and the private fields before them", () => {
        class A {
            a = this.#m() + this.#g;
            b = #y in this;
            #x = 3;
            #y = this.#x + 1;
            c = #y in this;
            #m() {
                return 1;
            }
            get #g() {
                return 1;
            }
            y() {
                return this.#y;
            }
        }
        repeat(() => {
            const a = new A();
            expect([a.a, a.b, a.c, a.y()]).toEqual([2, false, true, 4]);
        });
    });

    test("only private methods", () => {
        class A {
            constructor(x) {
                this.x = this.#m(x);
            }
            #m(x) {
                return x + 1;
            }
        }
        repeat(i => expect(new A(i).x).toBe(i + 1));
    });

    test("an object that has the private elements already", () => {
        class Field extends ReturnsItsArgument {
            #x = 1;
        }
        class Method extends ReturnsItsArgument {
            #x() {}
        }
        repeat(() => {
            for (const A of [Field, Method]) {
                const object = new A({});
                expect(() => new A(object)).toThrow(TypeError);
            }
        });
    });
});

describe("initializers", () => {
    test("new.target, direct eval, arrows and super properties", () => {
        class Parent {
            get name() {
                return "parent";
            }
        }
        class A extends Parent {
            target = new.target;
            evaluated = eval("var local = 2; this.before = 1; local + 1");
            self = () => this;
            name = super.name;
        }
        class B {
            target = new.target;
            evaluated = eval("this.before = 1; typeof local");
            self = () => this;
        }
        repeat(() => {
            const a = new A();
            expect([a.target, a.evaluated, a.before, a.name]).toEqual([undefined, 3, 1, "parent"]);
            expect(a.self()).toBe(a);
            const b = new B();
            expect([b.target, b.evaluated, b.before]).toEqual([undefined, "undefined", 1]);
            expect(b.self()).toBe(b);
        });
    });

    test("anonymous functions get the name of the field", () => {
        const key = "computed";
        class A {
            x = function () {};
            y = () => {};
            [key] = function () {};
            #z = class {};
            z() {
                return this.#z.name;
            }
        }
        repeat(() => {
            const a = new A();
            expect([a.x.name, a.y.name, a.computed.name, a.z()]).toEqual(["x", "y", "computed", "#z"]);
        });
    });

    test("constructing the class of the field with another new target", () => {
        let depth = 0;
        class Other {}
        class A {
            x = 1;
            nested = depth++ < 3 ? Reflect.construct(A, [], Other) : null;
            y = 2;
        }
        repeat(() => {
            depth = 0;
            let count = 0;
            for (let a = new A(); a !== null; a = a.nested) {
                expect(Object.keys(a)).toEqual(["x", "nested", "y"]);
                expect(Object.getPrototypeOf(a)).toBe(count === 0 ? A.prototype : Other.prototype);
                ++count;
            }
            expect(count).toBe(4);
        });
    });

    test("constructing the class of the field without end", () => {
        class A {
            x = new A();
        }
        class B extends Object {
            x = new B();
        }
        expect(() => new A()).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
        expect(() => new B()).toThrowWithMessage(InternalError, "Call stack size limit exceeded");
    });
});

describe("derived classes", () => {
    test("several of one base class with fields", () => {
        class Base {
            x = 1;
            #y = [2];
            z = this.constructor;
            y() {
                return this.#y[0];
            }
        }
        const classes = Array.from({ length: 6 }, (_, i) => {
            return class extends Base {
                [`own${i}`] = i;
            };
        });
        repeat(i => {
            const A = classes[i % classes.length];
            const a = new A();
            expect(Object.getPrototypeOf(a)).toBe(A.prototype);
            expect(Object.keys(a)).toEqual(["x", "z", `own${i % classes.length}`]);
            expect(a.z).toBe(A);
            expect(a.y()).toBe(2);
        });
    });

    test("super() in an arrow function, in eval and twice", () => {
        class Base {
            constructor(object) {
                if (object) return object;
            }
        }
        class Arrow extends Base {
            x = [1];
            #y = 2;
            constructor() {
                const callSuper = () => super();
                callSuper();
                this.after = this.#y;
            }
        }
        class Eval extends Base {
            x = [1];
            #y = 2;
            constructor() {
                eval("super()");
                this.after = this.#y;
            }
        }
        let initializers = 0;
        class Twice extends Base {
            x = ++initializers;
            constructor(object) {
                super(object);
                try {
                    super(object);
                } catch (error) {
                    this.error = error.name;
                }
            }
        }
        repeat(() => {
            for (const A of [Arrow, Eval]) {
                const a = new A();
                expect(Object.keys(a)).toEqual(["x", "after"]);
                expect([a.x[0], a.after]).toEqual([1, 2]);
            }
            initializers = 0;
            const twice = new Twice({});
            expect([twice.x, twice.error, initializers]).toEqual([1, "ReferenceError", 1]);
        });
    });

    test("super() in one branch of several", () => {
        class Base {}
        class A extends Base {
            x = [1];
            constructor(mode) {
                if (mode === 0) super();
                else if (mode === 1) super(mode);
                else super(...[mode]);
                this.mode = mode;
            }
        }
        repeat(i => {
            const a = new A(i % 3);
            expect(Object.keys(a)).toEqual(["x", "mode"]);
            expect(a.mode).toBe(i % 3);
        });
    });
});

test("more fields than operands can index", () => {
    const count = 300;
    let source = "(class {";
    for (let i = 0; i < count; ++i) source += i % 2 ? `f${i} = ${i};` : `f${i} = [${i}][0];`;
    const A = eval(`${source}})`);
    for (let i = 0; i < 20; ++i) {
        const a = new A();
        expect(Object.keys(a)).toHaveLength(count);
        for (let j = 0; j < count; ++j) expect(a[`f${j}`]).toBe(j);
    }
});
