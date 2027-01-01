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
                typedArray.reverse();
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("length is 0", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.reverse).toHaveLength(0);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.reverse).toHaveLength(0);
    });
});

describe("basic functionality", () => {
    test("Odd length array", () => {
        TYPED_ARRAYS.forEach(T => {
            const array = new T([1, 2, 3]);
            expect(array.reverse()).toEqual(new T([3, 2, 1]));
            expect(array).toEqual(new T([3, 2, 1]));
        });

        BIGINT_TYPED_ARRAYS.forEach(T => {
            const array = new T([1n, 2n, 3n]);
            expect(array.reverse()).toEqual(new T([3n, 2n, 1n]));
            expect(array).toEqual(new T([3n, 2n, 1n]));
        });
    });

    test("Even length array", () => {
        TYPED_ARRAYS.forEach(T => {
            const array = new T([1, 2]);
            expect(array.reverse()).toEqual(new T([2, 1]));
            expect(array).toEqual(new T([2, 1]));
        });

        BIGINT_TYPED_ARRAYS.forEach(T => {
            const array = new T([1n, 2n]);
            expect(array.reverse()).toEqual(new T([2n, 1n]));
            expect(array).toEqual(new T([2n, 1n]));
        });
    });

    test("Empty array", () => {
        TYPED_ARRAYS.forEach(T => {
            const array = new T([]);
            expect(array.reverse()).toEqual(new T([]));
            expect(array).toEqual(new T([]));
        });

        BIGINT_TYPED_ARRAYS.forEach(T => {
            const array = new T([]);
            expect(array.reverse()).toEqual(new T([]));
            expect(array).toEqual(new T([]));
        });
    });
});

test("reverse and toReversed stay within the view and preserve whole elements", () => {
    for (const Buffer of [ArrayBuffer, SharedArrayBuffer]) {
        const storage = new BigInt64Array(new Buffer(40));
        storage.set([99n, 0x123456789abcn, -1n, -(1n << 63n), 44n]);
        const view = storage.subarray(1, 4);
        const reversed = view.toReversed();
        expect(Array.from(reversed)).toEqual([-(1n << 63n), -1n, 0x123456789abcn]);
        expect(view[0]).toBe(0x123456789abcn);
        expect(view.reverse()).toBe(view);
        expect(Array.from(storage)).toEqual([99n, -(1n << 63n), -1n, 0x123456789abcn, 44n]);
    }
});
