test("integer indices preserve the receiver and proxy traps on fallback", () => {
    const read = new Function("object", "key", "return object[key];");
    const array = [, 1];
    const prototype = Object.create(Array.prototype);
    Object.setPrototypeOf(array, prototype);
    const keys = [];
    const proxy = new Proxy(array, {
        get(target, key, receiver) {
            keys.push(key);
            return Reflect.get(target, key, receiver);
        },
    });
    jit.prepare(read);
    for (let i = 0; i < 10; ++i) {
        read(array, i % 2);
        read(proxy, i % 2);
    }
    expect(jit.compile(read)).toBe(jit.enabled);
    keys.length = 0;
    Object.defineProperty(prototype, "0", {
        get() {
            return this;
        },
    });
    expect(read(array, 0)).toBe(array);
    expect(read(proxy, 0)).toBe(proxy);
    expect(read(proxy, 1)).toBe(1);
    expect(read(proxy, 2147483647)).toBeUndefined();
    expect(keys).toEqual(["0", "1", "2147483647"]);
    Object.defineProperty(prototype, "2", {
        get() {
            throw new RangeError();
        },
    });
    expect(() => read(proxy, 2)).toThrow(RangeError);
});
