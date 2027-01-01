test("basic functionality", () => {
    expect(Object).toHaveLength(1);
    expect(Object.name).toBe("Object");
    expect(Object.prototype).not.toHaveProperty("length");

    expect(typeof Object()).toBe("object");
    expect(typeof new Object()).toBe("object");

    expect(typeof Object(42)).toBe("object");
    expect(Object(42).valueOf()).toBe(42);
    expect(typeof Object("foo")).toBe("object");
    expect(Object("foo").valueOf()).toBe("foo");
});

test("wrappers have distinct identities and preserve the original primitive", () => {
    for (const [value, prototype] of [
        [false, Boolean.prototype],
        [-0, Number.prototype],
        [NaN, Number.prototype],
        [42n, BigInt.prototype],
        [Symbol("s"), Symbol.prototype],
        ["🎉", String.prototype],
    ]) {
        const a = Object(value);
        const b = new Object(value);
        expect(a).not.toBe(b);
        expect(Object.getPrototypeOf(a)).toBe(prototype);
        expect(Object.is(a.valueOf(), value)).toBeTrue();
        a.extra = 123;
        expect(b.extra).toBeUndefined();
        expect(Object(value).extra).toBeUndefined();
    }
});

test("boxed strings keep their length and indexed characters when named storage grows", () => {
    class Substring extends String {}
    const string = "ab🙂";
    for (const object of [Object(string), new String(string), new Substring(string)]) {
        const descriptor = { value: 4, writable: false, enumerable: false, configurable: false };
        expect(Object.getOwnPropertyDescriptor(object, "length")).toEqual(descriptor);
        for (let i = 0; i < 20; ++i) object["key" + i] = i;
        expect(Object.getOwnPropertyDescriptor(object, "length")).toEqual(descriptor);
        expect(object[2]).toBe(string[2]);
        expect(object[3]).toBe(string[3]);
        expect(object.key19).toBe(19);
        expect(object.valueOf()).toBe(string);
    }
    expect(new Substring(string)).toBeInstanceOf(Substring);
});
