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
                typedArray.toLocaleString();
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.toLocaleString).toHaveLength(0);

        const typedArray = new T(3);
        typedArray[0] = 1;
        typedArray[1] = 2;
        typedArray[2] = 3;

        expect(typedArray.toLocaleString()).toBe("1,2,3");
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.toLocaleString).toLocaleString(0);

        const typedArray = new T(3);
        typedArray[0] = 1n;
        typedArray[1] = 2n;
        typedArray[2] = 3n;

        expect(typedArray.toLocaleString()).toBe("1,2,3");
    });
});

test("formatting an element can detach the source", () => {
    const array = new Int16Array([1, 2, 3]);
    const original = Number.prototype.toLocaleString;
    try {
        Number.prototype.toLocaleString = function () {
            detachArrayBuffer(array.buffer);
            return "first";
        };
        expect(array.toLocaleString()).toBe("first,,");
    } finally {
        Number.prototype.toLocaleString = original;
    }
});
