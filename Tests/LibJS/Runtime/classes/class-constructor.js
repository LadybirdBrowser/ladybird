test("property initialization", () => {
    class A {
        constructor() {
            this.x = 3;
        }
    }

    expect(new A().x).toBe(3);
});

test("method initialization", () => {
    class A {
        constructor() {
            this.x = () => 10;
        }
    }

    expect(new A().x()).toBe(10);
});

test("initialize to class method", () => {
    class A {
        constructor() {
            this.x = this.method;
        }

        method() {
            return 10;
        }
    }

    expect(new A().x()).toBe(10);
});

test("constructor length affects class length", () => {
    class A {
        constructor() {}
    }

    expect(A).toHaveLength(0);

    class B {
        constructor(a, b, c = 2) {}
    }

    expect(B).toHaveLength(2);
});

test("must be invoked with 'new'", () => {
    class A {
        constructor() {}
    }

    expect(() => {
        A();
    }).toThrowWithMessage(TypeError, "Class constructor A must be called with 'new'");

    expect(() => {
        A.prototype.constructor();
    }).toThrowWithMessage(TypeError, "Class constructor A must be called with 'new'");
});

test("implicit constructor", () => {
    class A {}

    expect(new A()).toBeInstanceOf(A);
});

test("can call constructor without parentheses", () => {
    class A {}

    // prettier-ignore
    expect(new A).toBeInstanceOf(A);
});

test("a string literal key whose value is constructor names the constructor", () => {
    class A {
        "construct\u006fr"() {
            this.x = 1;
        }
    }
    expect(new A().x).toBe(1);
    expect(A.prototype.constructor).toBe(A);

    class B extends A {
        "\u0063onstructor"() {
            super();
            this.y = 2;
        }
    }
    const b = new B();
    expect([b.x, b.y]).toEqual([1, 2]);

    expect(`class C { "construct\\u006fr"() {} constructor() {} }`).not.toEval();
    expect(`class C { get "construct\\u006fr"() {} }`).not.toEval();
    expect(`class C { "construct\\u006fr" = 1; }`).not.toEval();
    expect(`class C { static "prot\\u006ftype"() {} }`).not.toEval();
    expect(`class C { static "prot\\u006ftype" = 1; }`).not.toEval();
});

test("the constructor can be any of the class elements", () => {
    class First {
        constructor() {
            this.from = "constructor";
        }
        a() {}
        b() {}
    }
    class Middle {
        a() {}
        constructor() {
            this.from = "constructor";
        }
        b() {}
    }
    class Last {
        a() {}
        b() {}
        constructor() {
            this.from = "constructor";
        }
    }
    // prettier-ignore
    class AfterSemicolons {
        ;;
        a() {}
        ;
        constructor() {
            this.from = "constructor";
        };
        b() {}
    }
    for (const C of [First, Middle, Last, AfterSemicolons]) {
        expect(new C().from).toBe("constructor");
        expect(C.prototype.constructor).toBe(C);
        expect(Object.getOwnPropertyNames(C.prototype)).toEqual(["constructor", "a", "b"]);
        expect(C.toString().includes("constructor()")).toBeTrue();
    }
});

test("elements named constructor that are not the constructor", () => {
    class A {
        first() {
            return 1;
        }
        static constructor() {
            return 2;
        }
        ["constructor"]() {
            return 3;
        }
    }
    expect(new A().first()).toBe(1);
    expect(A.constructor()).toBe(2);
    expect(new A().constructor()).toBe(3);
    expect(A.prototype.constructor).not.toBe(A);

    class B {
        a() {}
        constructor() {
            this.from = "constructor";
        }
    }
    expect(new B().from).toBe("constructor");
    expect(B.prototype.constructor).toBe(B);
});

test("classes without a constructor", () => {
    class Base {
        a() {
            return 1;
        }
    }
    class Derived extends Base {
        b() {
            return 2;
        }
    }
    const derived = new Derived();
    expect(derived.a()).toBe(1);
    expect(derived.b()).toBe(2);
    expect(Derived.prototype.constructor).toBe(Derived);

    // NB: The default constructor of a class that was compiled lazily is parsed again on its own.
    function makeClasses() {
        class LazyBase {
            x = 1;
        }
        class LazyDerived extends LazyBase {
            y = 2;
        }
        return new LazyDerived();
    }
    const lazy = makeClasses();
    expect([lazy.x, lazy.y]).toEqual([1, 2]);
});
