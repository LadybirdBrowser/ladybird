test("basic functionality", () => {
    function A() {}
    function B() {}

    A.prototype = new B();
    const C = new A();

    expect(A.prototype.isPrototypeOf(C)).toBeTrue();
    expect(B.prototype.isPrototypeOf(C)).toBeTrue();

    expect(A.isPrototypeOf(C)).toBeFalse();
    expect(B.isPrototypeOf(C)).toBeFalse();

    const D = new Object();
    expect(Object.prototype.isPrototypeOf(D)).toBeTrue();
    expect(Function.prototype.isPrototypeOf(D.toString)).toBeTrue();
    expect(Array.prototype.isPrototypeOf([])).toBeTrue();
});

test("a primitive receiver still walks through every proxy prototype", () => {
    let calls = 0;
    const tail = new Proxy(
        {},
        {
            getPrototypeOf() {
                ++calls;
                throw new RangeError();
            },
        }
    );
    const head = new Proxy(
        {},
        {
            getPrototypeOf() {
                ++calls;
                return tail;
            },
        }
    );
    expect(() => Object.prototype.isPrototypeOf.call(null, head)).toThrow(TypeError);
    expect(calls).toBe(0);
    expect(() => Object.prototype.isPrototypeOf.call(1, head)).toThrow(RangeError);
    expect(calls).toBe(2);
});
