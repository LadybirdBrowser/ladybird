test("length is 1", () => {
    expect(Array.prototype.includes).toHaveLength(1);
});

test("basic functionality", () => {
    var array = ["hello", "friends", 1, 2, false];

    expect([].includes()).toBeFalse();
    expect([undefined].includes()).toBeTrue();
    expect(array.includes("hello")).toBeTrue();
    expect(array.includes(1)).toBeTrue();
    expect(array.includes(1, -3)).toBeTrue();
    expect(array.includes("serenity")).toBeFalse();
    expect(array.includes(false, -1)).toBeTrue();
    expect(array.includes(2, -1)).toBeFalse();
    expect(array.includes(2, -100)).toBeTrue();
    expect(array.includes("friends", 100)).toBeFalse();
});

test("is unscopable", () => {
    expect(Array.prototype[Symbol.unscopables].includes).toBeTrue();
    const array = [];
    with (array) {
        expect(() => {
            includes;
        }).toThrowWithMessage(ReferenceError, "'includes' is not defined");
    }
});

test("holes read as undefined unless an index is inherited", () => {
    const array = [1, 2, 3];
    array.length = 100;
    expect(array.includes(undefined, 50)).toBeTrue();
    expect(array.indexOf(undefined, 50)).toBe(-1);
    expect(array.includes(3, 50)).toBeFalse();

    Object.setPrototypeOf(array, Object.create(Array.prototype, { 99: { value: 42 } }));
    expect(array.includes(undefined, 99)).toBeFalse();
    expect(array.includes(42, 99)).toBeTrue();
    expect(array.indexOf(42, 99)).toBe(99);
});
