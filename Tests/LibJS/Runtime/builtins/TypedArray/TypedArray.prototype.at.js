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
                typedArray.at(0);
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.at).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 1;
        typedArray[1] = 2;
        typedArray[2] = 3;

        expect(typedArray.at(0)).toBe(1);
        expect(typedArray.at(1)).toBe(2);
        expect(typedArray.at(2)).toBe(3);
        expect(typedArray.at(3)).toBeUndefined();
        expect(typedArray.at(Infinity)).toBeUndefined();
        expect(typedArray.at(-1)).toBe(3);
        expect(typedArray.at(-2)).toBe(2);
        expect(typedArray.at(-3)).toBe(1);
        expect(typedArray.at(-4)).toBeUndefined();
        expect(typedArray.at(-Infinity)).toBeUndefined();
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.at).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 1n;
        typedArray[1] = 2n;
        typedArray[2] = 3n;

        expect(typedArray.at(0)).toBe(1n);
        expect(typedArray.at(1)).toBe(2n);
        expect(typedArray.at(2)).toBe(3n);
        expect(typedArray.at(3)).toBeUndefined();
        expect(typedArray.at(Infinity)).toBeUndefined();
        expect(typedArray.at(-1)).toBe(3n);
        expect(typedArray.at(-2)).toBe(2n);
        expect(typedArray.at(-3)).toBe(1n);
        expect(typedArray.at(-4)).toBeUndefined();
        expect(typedArray.at(-Infinity)).toBeUndefined();
    });
});

test("out-of-range index is not converted to an integer type", () => {
    TYPED_ARRAYS.forEach(T => {
        const typedArray = new T(3);
        expect(typedArray.at(1e21)).toBeUndefined();
        expect(typedArray.at(-1e21)).toBeUndefined();
    });
});

test("the index is relative to the original length but the read uses the current view", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const array = new Uint8Array(buffer);
    array.set([1, 2, 3, 4]);
    expect(
        array.at({
            valueOf() {
                buffer.resize(3);
                return -2;
            },
        })
    ).toBe(3);
    expect(
        array.at({
            valueOf() {
                buffer.resize(1);
                return -1;
            },
        })
    ).toBeUndefined();
    expect(
        array.at({
            valueOf() {
                detachArrayBuffer(buffer);
                return 0;
            },
        })
    ).toBeUndefined();
});
