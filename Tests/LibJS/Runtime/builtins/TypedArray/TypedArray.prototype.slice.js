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
                typedArray.slice(0, 1);
            }).toThrowWithMessage(
                TypeError,
                "TypedArray contains a property which references a value at an index not contained within its buffer's bounds"
            );
        });
    });
});

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.slice).toHaveLength(2);

        const typedArray = new T(3);
        typedArray[0] = 1;
        typedArray[1] = 2;
        typedArray[2] = 3;

        const first_slice = typedArray.slice(1, 2);
        expect(first_slice).toHaveLength(1);
        expect(first_slice[0]).toBe(2);

        const second_slice = typedArray.slice(3, 1);
        expect(second_slice).toHaveLength(0);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        expect(T.prototype.slice).toHaveLength(2);

        const typedArray = new T(3);
        typedArray[0] = 1n;
        typedArray[1] = 2n;
        typedArray[2] = 3n;

        const first_slice = typedArray.slice(1, 2);
        expect(first_slice).toHaveLength(1);
        expect(first_slice[0]).toBe(2n);

        const second_slice = typedArray.slice(3, 1);
        expect(second_slice).toHaveLength(0);
    });
});

test("source buffer resized to zero while coercing bounds", () => {
    TYPED_ARRAYS.forEach(T => {
        const byteLength = 4 * T.BYTES_PER_ELEMENT;
        const arrayBuffer = new ArrayBuffer(byteLength, { maxByteLength: byteLength });
        const typedArray = new T(arrayBuffer);
        typedArray.fill(1);

        const start = {
            valueOf() {
                arrayBuffer.resize(0);
                return 1;
            },
        };

        const slice = typedArray.slice(start);
        expect(slice).toHaveLength(3);
        for (let i = 0; i < 3; ++i) expect(slice[i]).toBe(0);
    });
});

test("species can return an overlapping view", () => {
    for (const Buffer of [ArrayBuffer, SharedArrayBuffer]) {
        for (const Target of [Int8Array, Uint8ClampedArray, Int16Array]) {
            const buffer = new Buffer(10);
            const source = new Int8Array(buffer, 0, 4);
            source.set([7, -1, 2, 3]);
            const target = new Target(buffer, Target.BYTES_PER_ELEMENT, 4);
            source.constructor = {
                [Symbol.species]: function () {
                    return target;
                },
            };
            expect(source.slice()).toBe(target);
            // Each write can change the next element read by slice.
            expect(Array.from(target)).toEqual(Target === Int16Array ? [7, -1, 7, 0] : [7, 7, 7, 7]);
        }
    }
});

test("species can return a clamped view", () => {
    const source = new Int8Array([-128, -1, 0, 42, 127]);
    source.constructor = { [Symbol.species]: Uint8ClampedArray };
    expect(Array.from(source.slice(1, 4))).toEqual([0, 0, 42]);
});
