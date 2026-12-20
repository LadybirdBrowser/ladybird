test("in operator with objects", () => {
    const sym = Symbol();
    const o = { foo: "bar", bar: undefined, [sym]: "qux" };
    expect("" in o).toBeFalse();
    expect("foo" in o).toBeTrue();
    expect("bar" in o).toBeTrue();
    expect("baz" in o).toBeFalse();
    expect("toString" in o).toBeTrue();
    expect(sym in o).toBeTrue();
});

test("in operator with arrays", () => {
    const a = ["hello", "friends"];
    expect(0 in a).toBeTrue();
    expect(1 in a).toBeTrue();
    expect(2 in a).toBeFalse();
    expect("0" in a).toBeTrue();
    expect("hello" in a).toBeFalse();
    expect("friends" in a).toBeFalse();
    expect("length" in a).toBeTrue();
});

test("in operator with string object", () => {
    const s = new String("foo");
    expect("length" in s).toBeTrue();
});

test("error when used with primitives", () => {
    ["foo", 123, null, undefined].forEach(value => {
        expect(() => {
            "prop" in value;
        }).toThrowWithMessage(TypeError, "'in' operator must be used on an object");
    });
});

test("indexed membership observes holes, inherited properties and traps", () => {
    const array = [undefined, 1, 2];
    expect(0 in array).toBeTrue();
    delete array[1];
    expect(1 in array).toBeFalse();
    expect(2 in array).toBeTrue();

    Object.setPrototypeOf(array, {
        get 1() {
            throw new Error("membership must not read the property");
        },
        3: true,
        "-1": true,
    });
    expect(1 in array).toBeTrue();
    expect(3 in array).toBeTrue();
    expect((-1) in array).toBeTrue();
    expect(0 in new Proxy(array, { has: () => false })).toBeFalse();

    const key = {
        toString() {
            delete array[0];
            return "0";
        },
    };
    expect(key in array).toBeFalse();
});

test("an index can disappear and reappear during iteration", () => {
    const array = [0, 1, 2, 3];
    const seen = [];
    array.forEach((value, index) => {
        seen.push(value);
        if (index === 0) {
            array.length = 1;
            array.length = 4;
            array[2] = undefined;
            Object.setPrototypeOf(array, { 3: "inherited" });
        }
    });
    expect(seen).toEqual([0, undefined, "inherited"]);
});
