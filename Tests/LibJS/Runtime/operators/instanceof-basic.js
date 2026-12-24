test("basic functionality", () => {
    function Foo() {
        this.x = 123;
    }

    const foo = new Foo();
    expect(foo instanceof Foo).toBeTrue();
});

test("derived ES5 classes", () => {
    function Base() {
        this.is_base = true;
    }

    function Derived() {
        this.is_derived = true;
    }

    Object.setPrototypeOf(Derived.prototype, Base.prototype);

    const d = new Derived();
    expect(d instanceof Derived).toBeTrue();
    expect(d instanceof Base).toBeTrue();
});

test("issue #3930, instanceof on arrow function", () => {
    function f() {}
    const a = () => {};

    expect(() => {
        f instanceof a;
    }).toThrow(TypeError);
    expect(() => {
        a instanceof a;
    }).toThrow(TypeError);
});

test("constructor without @@hasInstance", () => {
    class C {}
    const c = new C();
    Object.setPrototypeOf(C, null);

    expect(c instanceof C).toBeTrue();
    expect({} instanceof C).toBeFalse();
    expect((() => {}) instanceof C).toBeFalse();
});

test("@@hasInstance defined later on a function the target inherits from", () => {
    class Base {}
    class Derived extends Base {}
    const derived = new Derived();

    expect(derived instanceof Derived).toBeTrue();
    expect(1 instanceof Derived).toBeFalse();

    Object.defineProperty(Base, Symbol.hasInstance, {
        value: instance => instance === 1,
        configurable: true,
    });
    expect(derived instanceof Derived).toBeFalse();
    expect(1 instanceof Derived).toBeTrue();

    delete Base[Symbol.hasInstance];
    expect(derived instanceof Derived).toBeTrue();
    expect(1 instanceof Derived).toBeFalse();
});

test("@@hasInstance is looked up through a proxy the target inherits from", () => {
    const lookups = [];
    function Target() {}
    Object.setPrototypeOf(
        Target,
        new Proxy(Function.prototype, {
            get(target, key, receiver) {
                lookups.push(key);
                return Reflect.get(target, key, receiver);
            },
        })
    );

    expect(new Target() instanceof Target).toBeTrue();
    expect(lookups).toEqual([Symbol.hasInstance]);
});

test("@@hasInstance is looked up through the [[Get]] of a host object the target inherits from", () => {
    class Target {}
    const parent = createObjectWithGetHook(value => value === 42);
    Object.setPrototypeOf(parent, Function.prototype);
    Object.setPrototypeOf(Target, parent);

    expect(42 instanceof Target).toBeTrue();
    expect(new Target() instanceof Target).toBeFalse();
});

test("the prototype chain of the value is walked through its proxies", () => {
    function Target() {}
    let lookups = 0;
    const value = new Proxy(
        {},
        {
            getPrototypeOf() {
                ++lookups;
                return Target.prototype;
            },
        }
    );

    expect(value instanceof Target).toBeTrue();
    expect(lookups).toBe(1);
});

test("a prototype property that is not an object", () => {
    function Target() {}
    Target.prototype = 1;

    expect(1 instanceof Target).toBeFalse();
    expect(() => ({}) instanceof Target).toThrow(TypeError);
});

test("a prototype property that is replaced", () => {
    function Target() {}
    const before = new Target();
    Target.prototype = {};
    const after = new Target();

    expect(before instanceof Target).toBeFalse();
    expect(after instanceof Target).toBeTrue();
});

test("bound functions use the function they are bound to", () => {
    function Target() {}
    const Bound = Target.bind(null);
    const DoublyBound = Bound.bind(null);

    expect(new Target() instanceof Bound).toBeTrue();
    expect(new Target() instanceof DoublyBound).toBeTrue();
    expect({} instanceof Bound).toBeFalse();
});

test("many targets with the same value", () => {
    const targets = [Object, Function, Array, Promise, Error, TypeError, Map, class {}, function () {}];
    const value = new TypeError();
    const results = targets.map(target => value instanceof target);

    expect(results).toEqual([true, false, false, false, true, true, false, false, false]);
});
