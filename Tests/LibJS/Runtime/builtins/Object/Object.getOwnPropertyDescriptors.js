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

test("array descriptor maps preserve holes, element attributes and length", () => {
    for (const array of [[1, , 3, ,], Object.seal([1, , 3]), Object.freeze([1, , 3]), Array(20)]) {
        const descriptors = Object.getOwnPropertyDescriptors(array);
        expect(Array.isArray(descriptors)).toBeFalse();
        expect(Object.keys(descriptors)).toEqual(Reflect.ownKeys(array));
        expect(Object.hasOwn(descriptors, 1)).toBeFalse();
        expect(descriptors[2]).toEqual(Reflect.getOwnPropertyDescriptor(array, 2));
        expect(descriptors.length).toEqual(Reflect.getOwnPropertyDescriptor(array, "length"));
    }

    const object = { 0: null, 2: undefined };
    const descriptors = Object.getOwnPropertyDescriptors(object);
    expect(Object.keys(descriptors)).toEqual(["0", "2"]);
    expect(descriptors[2].value).toBeUndefined();
    expect(Object.hasOwn(descriptors, "length")).toBeFalse();
});

test("string and typed array descriptors use their own attributes", () => {
    const string = Object.getOwnPropertyDescriptors("a\u{1f642}");
    expect(Object.keys(string)).toEqual(["0", "1", "2", "length"]);
    expect(string[1]).toEqual({ value: "\ud83d", writable: false, enumerable: true, configurable: false });
    expect(string[2].value).toBe("\ude42");
    expect(string.length).toEqual({ value: 3, writable: false, enumerable: false, configurable: false });

    const view = new BigInt64Array([1n, -2n]);
    const descriptors = Object.getOwnPropertyDescriptors(view);
    expect(Object.keys(descriptors)).toEqual(["0", "1"]);
    expect(descriptors[1]).toEqual({ value: -2n, writable: true, enumerable: true, configurable: true });
    view[1] = 4n;
    expect(descriptors[1].value).toBe(-2n);
});

test("descriptor maps track a resized buffer", () => {
    const buffer = new ArrayBuffer(16, { maxByteLength: 32 });
    const tracking = new Uint32Array(buffer, 4);
    const fixed = new Uint32Array(buffer, 4, 2);
    tracking[0] = 42;
    expect(Object.getOwnPropertyDescriptors(fixed)[0].value).toBe(42);
    buffer.resize(8);
    expect(Object.keys(Object.getOwnPropertyDescriptors(tracking))).toEqual(["0"]);
    expect(Object.getOwnPropertyDescriptors(fixed)).toEqual({});
    buffer.resize(24);
    expect(Object.getOwnPropertyDescriptors(tracking)[4].value).toBe(0);
    expect(Object.keys(Object.getOwnPropertyDescriptors(fixed))).toEqual(["0", "1"]);
});

test("descriptor maps of arrays keep length ahead of named properties and symbols", () => {
    const symbol = Symbol();
    function getter() {
        throw new Error("unexpected call");
    }
    const array = [1, , 3];
    array[symbol] = getter;
    Object.defineProperty(array, "extra", { get: getter });
    Object.defineProperty(array, "__proto__", { value: 42 });
    Object.freeze(array);
    const descriptors = Object.getOwnPropertyDescriptors(array);
    expect(Reflect.ownKeys(descriptors)).toEqual(["0", "2", "length", "extra", "__proto__", symbol]);
    expect(descriptors.extra.get).toBe(getter);
    expect(descriptors[symbol].value).toBe(getter);
    expect(descriptors.__proto__.value).toBe(42);
    expect(descriptors.length.writable).toBeFalse();
    expect(Object.getPrototypeOf(descriptors)).toBe(Object.prototype);
});

test("descriptor maps include sparse entries with individual attributes and extra properties on views", () => {
    const array = [];
    function setter() {}
    array[3000000] = 10;
    Object.defineProperty(array, 20, { set: setter });
    array.name = "sparse";
    const descriptors = Object.getOwnPropertyDescriptors(array);
    expect(Reflect.ownKeys(descriptors)).toEqual(["20", "3000000", "length", "name"]);
    expect(descriptors[20]).toEqual({ get: undefined, set: setter, enumerable: false, configurable: false });
    expect(descriptors.length.value).toBe(3000001);
    expect(descriptors[3000000].value).toBe(10);

    const view = new Float32Array([1.5, 2]);
    Object.defineProperty(view, "length", { value: 0 });
    view.extra = array;
    const named = Object.getOwnPropertyDescriptors(view);
    expect(Reflect.ownKeys(named)).toEqual(["0", "1", "length", "extra"]);
    expect(named[0].value).toBe(1.5);
    expect(named.length.value).toBe(0);
    expect(named.extra.value).toBe(array);
});
