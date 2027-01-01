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

test("basic functionality", () => {
    TYPED_ARRAYS.forEach(T => {
        const newTypedArray = T.from([1, 2, 3]);
        expect(newTypedArray[0]).toBe(1);
        expect(newTypedArray[1]).toBe(2);
        expect(newTypedArray[2]).toBe(3);
    });

    BIGINT_TYPED_ARRAYS.forEach(T => {
        const newTypedArray = T.from([1n, 2n, 3n]);
        expect(newTypedArray[0]).toBe(1n);
        expect(newTypedArray[1]).toBe(2n);
        expect(newTypedArray[2]).toBe(3n);
    });
});

test("is inherited from TypedArray base class", () => {
    TYPED_ARRAYS.forEach(T1 => {
        TYPED_ARRAYS.forEach(T2 => {
            expect(T1.from).toBe(T2.from);
        });
    });
});

test("typed array inputs use the selected iterator", () => {
    const source = new Int16Array([-5, 9, 300, 11]).subarray(0, 3);
    expect(Array.from(Uint8ClampedArray.from(source))).toEqual([0, 9, 255]);
    source[Symbol.iterator] = function* () {
        yield 42;
    };
    expect(Array.from(Int16Array.from(source))).toEqual([42]);
});

test("a typed array is read before the constructor or mapper runs", () => {
    const source = new Uint16Array([1, 2, 3]);
    function Constructor(length) {
        source.fill(17);
        return new Uint16Array(length);
    }
    expect(Array.from(Uint16Array.from.call(Constructor, source))).toEqual([1, 2, 3]);

    const mapped = Uint16Array.from(source, value => {
        source.fill(42);
        return value;
    });
    expect(Array.from(mapped)).toEqual([17, 17, 17]);
});

test("empty typed arrays need no content type conversion", () => {
    expect(BigUint64Array.from(new Uint8Array()).length).toBe(0);
    expect(Uint8Array.from(new BigInt64Array()).length).toBe(0);
    expect(() => BigUint64Array.from(new Uint8Array(1))).toThrow(TypeError);
    expect(() => Uint8Array.from(new BigInt64Array(1))).toThrow(TypeError);
});

test("element conversion can resize the typed array returned by the constructor", () => {
    const buffer = new ArrayBuffer(3, { maxByteLength: 3 });
    const target = new Uint8Array(buffer, 0, 3);

    function Destination() {
        return target;
    }

    const values = [
        {
            valueOf() {
                buffer.resize(1);
                return 1;
            },
        },
        {
            valueOf() {
                buffer.resize(3);
                return 2;
            },
        },
        3,
    ];
    expect(Uint8Array.from.call(Destination, values)).toBe(target);
    expect([...target]).toEqual([0, 2, 3]);
});
