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
                typedArray.fill(0);
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.fill).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 1;
        typedArray[1] = 2;
        typedArray[2] = 3;

        expect(typedArray.fill(0)).toBe(typedArray);

        expect(typedArray[0]).toBe(0);
        expect(typedArray[1]).toBe(0);
        expect(typedArray[2]).toBe(0);

        expect(typedArray.fill(5, 1, 2)).toBe(typedArray);

        expect(typedArray[0]).toBe(0);
        expect(typedArray[1]).toBe(5);
        expect(typedArray[2]).toBe(0);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.fill).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 1n;
        typedArray[1] = 2n;
        typedArray[2] = 3n;

        expect(typedArray.fill(0n)).toBe(typedArray);

        expect(typedArray[0]).toBe(0n);
        expect(typedArray[1]).toBe(0n);
        expect(typedArray[2]).toBe(0n);

        expect(typedArray.fill(5n, 1, 2)).toBe(typedArray);

        expect(typedArray[0]).toBe(0n);
        expect(typedArray[1]).toBe(5n);
        expect(typedArray[2]).toBe(0n);
    });
});

test("negative start after negative end", () => {
    TYPED_ARRAYS.forEach(T => {
        const typedArray = new T(5);

        expect(typedArray.fill(8, -1, -3)).toBe(typedArray);

        for (let i = 0; i < 5; ++i) expect(typedArray[i]).toBe(0);
    });
});

test("fill values of every element type", () => {
    expect(Array.from(new Float64Array(3).fill(-0.5, 1))).toEqual([0, -0.5, -0.5]);
    expect(Object.is(new Float64Array(1).fill(-0)[0], -0)).toBeTrue();
    expect(Array.from(new Float32Array(2).fill(NaN))).toEqual([NaN, NaN]);
    expect(Array.from(new Float16Array(2).fill(1 / 3))).toEqual([0.333251953125, 0.333251953125]);
    expect(Array.from(new Uint8ClampedArray(3).fill(300.5))).toEqual([255, 255, 255]);
    expect(Array.from(new Int16Array(3).fill(-1.9, 0, 2))).toEqual([-1, -1, 0]);
    expect(Array.from(new Uint32Array(2).fill(-1))).toEqual([4294967295, 4294967295]);
    expect(Array.from(new BigInt64Array(3).fill(-5n, 1))).toEqual([0n, -5n, -5n]);
    expect(Array.from(new BigUint64Array(2).fill(-1n))).toEqual([18446744073709551615n, 18446744073709551615n]);
    expect(Array.from(new Int32Array(new SharedArrayBuffer(12)).fill(-2, 1))).toEqual([0, -2, -2]);
});

test("fill with a value that resizes the buffer", () => {
    const buffer = new ArrayBuffer(8, { maxByteLength: 16 });
    const tracking = new Uint8Array(buffer);
    tracking.fill({
        valueOf() {
            buffer.resize(3);
            return 1;
        },
    });
    expect(Array.from(tracking)).toEqual([1, 1, 1]);
});
