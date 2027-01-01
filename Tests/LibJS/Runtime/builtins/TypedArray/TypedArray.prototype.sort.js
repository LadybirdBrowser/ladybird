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
                typedArray.sort();
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.sort).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 3;
        typedArray[1] = 1;
        typedArray[2] = 2;

        expect(typedArray.sort()).toBe(typedArray);
        expect(typedArray[0]).toBe(1);
        expect(typedArray[1]).toBe(2);
        expect(typedArray[2]).toBe(3);

        expect(typedArray.sort(() => -1)).toBe(typedArray);
        expect(typedArray[0]).toBe(3);
        expect(typedArray[1]).toBe(2);
        expect(typedArray[2]).toBe(1);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.sort).toHaveLength(1);

        const typedArray = new T(3);
        typedArray[0] = 3n;
        typedArray[1] = 1n;
        typedArray[2] = 2n;

        expect(typedArray.sort()).toBe(typedArray);
        expect(typedArray[0]).toBe(1n);
        expect(typedArray[1]).toBe(2n);
        expect(typedArray[2]).toBe(3n);

        expect(typedArray.sort(() => -1)).toBe(typedArray);
        expect(typedArray[0]).toBe(3n);
        expect(typedArray[1]).toBe(2n);
        expect(typedArray[2]).toBe(1n);
    });
});

test("order of special numbers", () => {
    [Float16Array, Float32Array, Float64Array].forEach(T => {
        // The sign bit of a NaN has no meaning, so it must not affect where the NaN goes.
        const typedArray = new T([1, 0, Infinity, -0, -Infinity, 0, -1, -0, 0.5, 0]);
        const bytes = new Uint8Array(typedArray.buffer);
        bytes.fill(0xff, 5 * T.BYTES_PER_ELEMENT, 6 * T.BYTES_PER_ELEMENT);
        typedArray[1] = NaN;

        const expected = [-Infinity, -1, -0, -0, 0, 0.5, 1, Infinity, NaN, NaN];
        for (const sorted of [typedArray.toSorted(), typedArray.sort()]) {
            for (let i = 0; i < expected.length; ++i) expect(sorted[i]).toBe(expected[i]);
        }
    });
});

test("many elements", () => {
    TYPED_ARRAYS.forEach(T => {
        const typedArray = new T(300);
        for (let i = 0; i < typedArray.length; ++i) typedArray[i] = (i * 7919) % 251;

        const expected = Array.from(typedArray).sort((a, b) => a - b);
        expect(Array.from(typedArray.toSorted())).toEqual(expected);
        expect(Array.from(typedArray.sort())).toEqual(expected);
    });
});

test("detached buffer", () => {
    TYPED_ARRAYS.forEach(T => {
        const typedArray = new T(3);
        typedArray[0] = 3;
        typedArray[1] = 1;
        typedArray[2] = 2;

        typedArray.sort((a, b) => {
            detachArrayBuffer(typedArray.buffer);
            return a - b;
        });

        expect(typedArray[0]).toBeUndefined();
        expect(typedArray[1]).toBeUndefined();
        expect(typedArray[2]).toBeUndefined();
    });
});

test("write back only the part of a length-tracking view that survives a resize", () => {
    const buffer = new ArrayBuffer(8, { maxByteLength: 16 });
    const array = new Uint16Array(buffer, 2);
    const all = new Uint16Array(buffer);
    all.set([99, 3, 2, 1]);
    array.sort((a, b) => {
        buffer.resize(6);
        return a - b;
    });
    expect(Array.from(all)).toEqual([99, 1, 2]);
});

test("do not write to a fixed-length view that becomes out of bounds", () => {
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const array = new Uint8Array(buffer, 1, 3);
    const all = new Uint8Array(buffer);
    all.set([99, 3, 2, 1]);
    array.sort((a, b) => {
        buffer.resize(3);
        return a - b;
    });
    expect(Array.from(all)).toEqual([99, 3, 2]);
});

test("growing the buffer during comparison leaves the new elements alone", () => {
    const buffer = new ArrayBuffer(24, { maxByteLength: 32 });
    const array = new BigInt64Array(buffer);
    array.set([3n, 2n, 1n]);
    array.sort((a, b) => {
        buffer.resize(32);
        array[3] = 9n;
        return Number(a - b);
    });
    expect(Array.from(array)).toEqual([1n, 2n, 3n, 9n]);
});

test("sort a subview of signed and unsigned 64-bit integers", () => {
    for (const Buffer of [ArrayBuffer, SharedArrayBuffer]) {
        const all = new BigUint64Array(new Buffer(6 * BigUint64Array.BYTES_PER_ELEMENT));
        const signBit = 1n << 63n;
        all.set([17n, signBit, signBit - 1n, -1n, 0n, 23n]);
        const signed = new BigInt64Array(all.buffer, 8, 4);
        expect(Array.from(signed.toSorted())).toEqual([-signBit, -1n, 0n, signBit - 1n]);
        expect(signed[0]).toBe(-signBit);
        signed.sort();
        expect(Array.from(all)).toEqual([17n, signBit, (1n << 64n) - 1n, 0n, signBit - 1n, 23n]);
        all.subarray(1, 5).sort();
        expect(Array.from(all)).toEqual([17n, 0n, signBit - 1n, signBit, (1n << 64n) - 1n, 23n]);
    }
});
