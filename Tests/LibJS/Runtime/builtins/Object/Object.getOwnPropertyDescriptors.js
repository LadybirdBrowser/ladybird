test("complete descriptors keep their values and functions alive", () => {
    function makeDescriptors() {
        return Object.getOwnPropertyDescriptors({
            data: { answer: 42 },
            get accessor() {
                return this.answer;
            },
            set accessor(value) {
                this.answer = value;
            },
        });
    }

    const { data, accessor } = makeDescriptors();
    runAfterMovingCollection(() => {
        expect(Object.keys(data)).toEqual(["value", "writable", "enumerable", "configurable"]);
        expect(Object.keys(accessor)).toEqual(["get", "set", "enumerable", "configurable"]);
        expect(accessor.get.call(data.value)).toBe(42);
        accessor.set.call(data.value, 123);
        expect(data.value.answer).toBe(123);
    });
});

test("every key gets an independent descriptor on an ordinary result", () => {
    const symbol = Symbol();
    const source = Object.create(null);
    source.__proto__ = { nested: true };
    source[symbol] = source.__proto__;
    source.b = 3;
    source.c = 4;
    delete source.b;
    source.b = 5;
    Object.preventExtensions(source);
    const first = Object.getOwnPropertyDescriptors(source);
    const second = Object.getOwnPropertyDescriptors(source);
    expect(Object.getPrototypeOf(first)).toBe(Object.prototype);
    expect(Object.isExtensible(first)).toBeTrue();
    expect(Reflect.ownKeys(first)).toEqual(["__proto__", "c", "b", symbol]);
    expect(first[symbol]).not.toBe(first.__proto__);
    expect(first.__proto__.value).toBe(source.__proto__);
    expect(first[symbol].value).toBe(first.__proto__.value);
    expect(first.b).toEqual({ value: 5, writable: true, enumerable: true, configurable: true });
    first.b.value = 6;
    delete first.c;
    expect(source.b).toBe(5);
    expect(second.b.value).toBe(5);
    expect(second.c.value).toBe(4);
});

test("property additions and deletions on either object are independent", () => {
    for (const count of [3, 192]) {
        const source = {};
        for (let i = 0; i < count; ++i) source["p" + i] = { i };
        const descriptors = Object.getOwnPropertyDescriptors(source);
        delete source.p1;
        source.later = 1;
        delete descriptors.p0;
        descriptors.extra = 2;
        expect(descriptors.p1.value.i).toBe(1);
        expect(descriptors.p2.value).toBe(source.p2);
        expect(Object.hasOwn(descriptors, "later")).toBeFalse();
        expect(Object.hasOwn(source, "extra")).toBeFalse();
        expect(source.p0.i).toBe(0);
    }
});

test("descriptor maps preserve non-default properties without invoking getters", () => {
    const symbol = Symbol("symbol");
    let calls = 0;
    const getter = () => ++calls;
    const source = { a: 1, [symbol]: 2, b: 3 };
    Object.defineProperty(source, "hidden", { get: getter });
    Object.freeze(source);
    for (let i = 0; i < 10; ++i) {
        const descriptors = Object.getOwnPropertyDescriptors(source);
        expect(Reflect.ownKeys(descriptors)).toEqual(["a", "b", "hidden", symbol]);
        expect(descriptors.hidden.get).toBe(getter);
        expect(descriptors.hidden.set).toBeUndefined();
        expect(descriptors[symbol]).toEqual({ value: 2, writable: false, enumerable: true, configurable: false });
        expect(Object.getOwnPropertyDescriptor(descriptors, "hidden")).toEqual({
            value: descriptors.hidden,
            writable: true,
            enumerable: true,
            configurable: true,
        });
        expect(Object.isExtensible(descriptors)).toBeTrue();
        expect(calls).toBe(0);
    }
});

test("private names stay private when describing ordinary objects", () => {
    class Example {
        #field = 1;
        publicField = 2;
    }
    const source = new Example();
    Object.defineProperty(source, "hidden", { value: 3 });
    expect(Reflect.ownKeys(Object.getOwnPropertyDescriptors(source))).toEqual(["publicField", "hidden"]);
});
