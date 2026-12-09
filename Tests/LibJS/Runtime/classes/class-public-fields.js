test("basic functionality", () => {
    class A {
        number = 3;

        string = "foo";

        uninitialized;
    }

    const a = new A();
    expect(a.number).toBe(3);
    expect(a.string).toBe("foo");
    expect(a.uninitialized).toBeUndefined();
});

test("literal field initializers", () => {
    class A {
        pos_int = 42;
        pos_float = 3.14;
        neg_int = -1;
        neg_float = -2.5;
        neg_zero = -0;
        bool_true = true;
        bool_false = false;
        null_val = null;
        str_val = "hello";
        static s_int = 99;
        static s_neg = -7;
        static s_str = "world";
    }

    const a = new A();
    expect(a.pos_int).toBe(42);
    expect(a.pos_float).toBe(3.14);
    expect(a.neg_int).toBe(-1);
    expect(a.neg_float).toBe(-2.5);
    expect(a.neg_zero).toBe(-0);
    expect(1 / a.neg_zero).toBe(-Infinity);
    expect(a.bool_true).toBeTrue();
    expect(a.bool_false).toBeFalse();
    expect(a.null_val).toBeNull();
    expect(a.str_val).toBe("hello");
    expect(A.s_int).toBe(99);
    expect(A.s_neg).toBe(-7);
    expect(A.s_str).toBe("world");
});

test("fields without an initializer", () => {
    const f = () => 2;
    class A {
        x;
        y = 1;
        z = f();
        #p;
        static s;
        hasP() {
            return #p in this && this.#p === undefined;
        }
    }

    const a = new A();
    expect(Object.getOwnPropertyNames(a)).toEqual(["x", "y", "z"]);
    expect(a.x).toBeUndefined();
    expect(a.y).toBe(1);
    expect(a.z).toBe(2);
    expect(a.hasP()).toBeTrue();
    expect(Object.hasOwn(A, "s")).toBeTrue();
    expect(A.s).toBeUndefined();
});

test("an initializer of undefined reads the binding", () => {
    const undefined = 5;
    class A {
        x = undefined;
    }
    expect(new A().x).toBe(5);
});

test("extended name syntax", () => {
    class A {
        "field with space" = 1;

        12 = "twelve";

        [`he${"llo"}`] = 3;
    }

    const a = new A();
    expect(a["field with space"]).toBe(1);
    expect(a[12]).toBe("twelve");
    expect(a.hello).toBe(3);
});

test("initializer has correct this value", () => {
    class A {
        this_val = this;

        this_name = this.this_val;
    }

    const a = new A();
    expect(a.this_val).toBe(a);
    expect(a.this_name).toBe(a);
});

test("field initializers do not inherit await expressions", () => {
    var await = 42;

    async function getClass() {
        return class {
            field = await;
        };
    }

    expect("async () => class { [await] = 1 };").not.toEval();
    expect("async () => class { field = await 1 };").not.toEval();

    return getClass().then(A => {
        expect(new A().field).toBe(42);
    });
});

test("static fields", () => {
    class A {
        static simple = 1;
        simple = 2;

        static "with space" = 3;

        static 24 = "two dozen";

        static [`he${"llo"}`] = "friends";

        static this_val = this;
        static this_name = this.name;
        static this_val2 = this.this_val;
    }

    expect(A.simple).toBe(1);
    expect(A["with space"]).toBe(3);
    expect(A[24]).toBe("two dozen");
    expect(A.hello).toBe("friends");

    expect(A.this_val).toBe(A);
    expect(A.this_name).toBe("A");
    expect(A.this_val2).toBe(A);

    const a = new A();
    expect(a.simple).toBe(2);
});

test("instance fields are defined before static code runs", () => {
    const key = name => name;
    class A {
        static first = new this();
        [key("b")] = 1;
        #p = 2;
        [key("a")] = 3;
        static fromBlock;
        static {
            this.fromBlock = new this();
        }
        getP() {
            return this.#p;
        }
    }

    for (const instance of [A.first, A.fromBlock]) {
        expect(Object.keys(instance)).toEqual(["b", "a"]);
        expect(instance.getP()).toBe(2);
    }
});

test("with super class", () => {
    class A {
        super_field = 3;
    }

    class B extends A {
        references_super_field = super.super_field;
        arrow_ref_super = () => (super.super_field = 4);
    }

    const b = new B();
    expect(b.super_field).toBe(3);
    expect(b.references_super_field).toBeUndefined();
    b.arrow_ref_super();
    expect(b.super_field).toBe(4);
});

test("'arguments' is not allowed in class field initializer", () => {
    expect("class A { a = arguments; }").not.toEval();
    expect("class B { static b = arguments; }").not.toEval();

    class C {
        c = eval("arguments");
    }

    expect(() => {
        new C();
    }).toThrowWithMessage(SyntaxError, "'arguments' is not allowed in class field initializer");

    expect(() => {
        class D {
            static d = eval("arguments");
        }
    }).toThrowWithMessage(SyntaxError, "'arguments' is not allowed in class field initializer");
});

test("using 'arguments' via indirect eval throws at runtime instead of parse time", () => {
    const indirect = eval;

    class A {
        a = indirect("arguments");
    }

    expect(() => {
        new A();
    }).toThrowWithMessage(ReferenceError, "'arguments' is not defined");

    expect(() => {
        class B {
            static b = indirect("arguments");
        }
    }).toThrowWithMessage(ReferenceError, "'arguments' is not defined");
});

test("anonymous function initializer is named by a literal key", () => {
    class A {
        static 0x10 = function () {};
        static 0x20n = function () {};
        static "a string" = () => {};
    }

    expect(A[16].name).toBe("16");
    expect(A[32].name).toBe("32");
    expect(A["a string"].name).toBe("a string");
});

test("anonymous function initializer is named by a computed key", () => {
    const key = "named";
    const symbol = Symbol("description");
    class A {
        static [key] = function () {};
        static [`${key}Class`] = class {
            static seenName = this.name;
        };
        static [symbol] = () => {};
        [key] = () => {};
        static [(0, "notAnonymous")] = (0, function () {});
    }

    expect(A.named.name).toBe("named");
    expect(A.namedClass.name).toBe("namedClass");
    expect(A.namedClass.seenName).toBe("namedClass");
    expect(A[symbol].name).toBe("[description]");
    expect(new A().named.name).toBe("named");
    expect(A.notAnonymous.name).toBe("");
});

test("each evaluation of a class names initializers by its own computed keys", () => {
    function makeClass(key) {
        return class {
            [key] = function () {};
        };
    }

    const First = makeClass("first");
    const Second = makeClass("second");
    expect(new First().first.name).toBe("first");
    expect(new Second().second.name).toBe("second");
});

test("regex field initializer", () => {
    class A {
        pattern = /hello/;
        flags = /world/gi;
        static s_pattern = /static/m;
    }

    const a = new A();
    expect(a.pattern).toBeInstanceOf(RegExp);
    expect(a.pattern.source).toBe("hello");
    expect(a.flags.flags).toBe("gi");
    expect(A.s_pattern.source).toBe("static");
    expect(A.s_pattern.flags).toBe("m");
});

describe("class fields with a 'special' name", () => {
    test("static", () => {
        class A {
            static;
        }
        expect("static" in new A()).toBeTrue();

        class B {
            static;
        }
        expect("static" in new B()).toBeTrue();

        class C {
            static a;
        }
        expect("static" in new C()).toBeFalse();
        expect("a" in new C()).toBeFalse();

        expect("a" in C).toBeTrue();
        expect("static" in C).toBeFalse();
    });

    test("async", () => {
        class A {
            async;
        }
        expect("async" in new A()).toBeTrue();

        class B {
            async;
        }
        expect("async" in new B()).toBeTrue();

        class C {
            async;
            a;
        }
        expect("async" in new C()).toBeTrue();
        expect("a" in new C()).toBeTrue();
    });
});
