const TYPED_ARRAYS = [
    Uint8Array,
    Uint8ClampedArray,
    Uint16Array,
    Uint32Array,
    Int8Array,
    Int16Array,
    Int32Array,
    Float16Array,
    Float32Array,
    Float64Array,
];

const BIGINT_TYPED_ARRAYS = [BigUint64Array, BigInt64Array];

describe("errors", () => {
    test("ArrayBuffer out of bounds", () => {
        TYPED_ARRAYS.forEach(T => {
            let arrayBuffer = new ArrayBuffer(T.BYTES_PER_ELEMENT * 2, {
                maxByteLength: T.BYTES_PER_ELEMENT * 4,
            });

            let typedArray = new T(arrayBuffer, T.BYTES_PER_ELEMENT, 1);
            arrayBuffer.resize(T.BYTES_PER_ELEMENT);

            expect(() => {
                typedArray.values();
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("length is 0", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.values).toHaveLength(0);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.values).toHaveLength(0);
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        const a = new T([30, 40, 50]);
        const it = a.values();
        expect(it.next()).toEqual({ value: 30, done: false });
        expect(it.next()).toEqual({ value: 40, done: false });
        expect(it.next()).toEqual({ value: 50, done: false });
        expect(it.next()).toEqual({ value: undefined, done: true });
        expect(it.next()).toEqual({ value: undefined, done: true });
        expect(it.next()).toEqual({ value: undefined, done: true });
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        const a = new T([30n, 40n, 50n]);
        const it = a.values();
        expect(it.next()).toEqual({ value: 30n, done: false });
        expect(it.next()).toEqual({ value: 40n, done: false });
        expect(it.next()).toEqual({ value: 50n, done: false });
        expect(it.next()).toEqual({ value: undefined, done: true });
        expect(it.next()).toEqual({ value: undefined, done: true });
        expect(it.next()).toEqual({ value: undefined, done: true });
    });
});

test("the iterator checks the view bounds on every step", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const array = new Uint8Array(buffer, 1, 3);
    array.set([8, 9, 10]);
    const iterator = array.values();
    expect(iterator.next().value).toBe(8);
    buffer.resize(3);
    expect(() => iterator.next()).toThrow(TypeError);
    buffer.resize(4);
    expect(iterator.next().value).toBe(9);
    expect(iterator.next().value).toBe(0);
    expect(iterator.next().done).toBeTrue();
});
