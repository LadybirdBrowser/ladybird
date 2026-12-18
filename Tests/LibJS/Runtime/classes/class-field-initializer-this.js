test("arrow functions keep this", () => {
    class A {
        getSelf = () => this;
        getSelfOfNested = () => () => this;
        getSelfOfDefault = (self = this) => self;
    }
    const a = new A();
    const b = new A();
    expect(a.getSelf()).toBe(a);
    expect(a.getSelfOfNested()()).toBe(a);
    expect(a.getSelfOfDefault()).toBe(a);
    expect(b.getSelf()).toBe(b);
});

test("arrow functions in and around eval keep this", () => {
    class A {
        getSelf = eval("() => this");
        getSelfLater = () => eval("this");
    }
    const a = new A();
    expect(a.getSelf()).toBe(a);
    expect(a.getSelfLater()).toBe(a);
});

test("arrow functions with super properties keep this", () => {
    class A {
        get value() {
            return this.number + 1;
        }
    }
    class B extends A {
        number = 41;
        getValue = () => super.value;
    }
    const b = new B();
    expect(b.getValue()).toBe(42);
});

test("arrow functions see an undefined new.target", () => {
    class A {
        getTarget = () => new.target;
    }
    expect(new A().getTarget()).toBeUndefined();
});

test("classes in functions and arrow functions", () => {
    function outer() {
        const arrow = () => {
            class A {
                self = this;
                getSelf = () => this;
            }
            return [new A(), this];
        };
        class B {
            self = this;
        }
        return [...arrow(), new B(), this];
    }
    const receiver = {};
    const [a, arrowThis, b, outerThis] = outer.call(receiver);
    expect(a.self).toBe(a);
    expect(a.getSelf()).toBe(a);
    expect(arrowThis).toBe(receiver);
    expect(b.self).toBe(b);
    expect(outerThis).toBe(receiver);
});

test("computed keys see the this value around the class", () => {
    function outer() {
        return () =>
            class {
                [this.key] = this;
            };
    }
    const A = outer.call({ key: "a" })();
    const a = new A();
    expect(a.a).toBe(a);
});

test("classes in initializers", () => {
    class A {
        Inner = class {
            outer = this;
            static self = this;
        };
        self = this;
    }
    const a = new A();
    const inner = new a.Inner();
    expect(inner.outer).toBe(inner);
    expect(a.Inner.self).toBe(a.Inner);
    expect(a.self).toBe(a);
});

test("static fields", () => {
    class A {
        static self = this;
        static getSelf = () => this;
    }
    expect(A.self).toBe(A);
    expect(A.getSelf()).toBe(A);
});
