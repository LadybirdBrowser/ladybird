const typedArrays = [
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    Float16Array,
    Float32Array,
    Float64Array,
    BigInt64Array,
    BigUint64Array,
];

test("searches respect view bounds, direction and fromIndex", () => {
    for (const T of typedArrays) {
        const big = T === BigInt64Array || T === BigUint64Array;
        const value = big ? 7n : 7;
        const storage = new T(73).fill(value);
        const view = storage.subarray(1, -1);
        view.fill(big ? 0n : 0);
        expect(view.includes(value)).toBeFalse();
        expect(view.indexOf(value)).toBe(-1);
        expect(view.lastIndexOf(value)).toBe(-1);

        for (const index of [3, 31, 32, 69]) view[index] = value;
        expect(view.indexOf(value)).toBe(3);
        expect(view.indexOf(value, 4)).toBe(31);
        expect(view.indexOf(value, -39)).toBe(32);
        expect(view.lastIndexOf(value)).toBe(69);
        expect(view.lastIndexOf(value, -3)).toBe(32);
        expect(view.lastIndexOf(value, 31)).toBe(31);
        expect(view.lastIndexOf(value, undefined)).toBe(-1);
        expect(view.includes(value, 70)).toBeFalse();
    }
});

test("search values must be exactly representable and are never coerced", () => {
    for (const [view, other] of [
        [new Uint8Array([0]), 256],
        [new Uint8ClampedArray([255]), 300],
        [new Int8Array([-1]), 255],
        [new Int32Array([0]), 0.1],
        [new Uint32Array([0xffffffff]), -1],
        [new Float16Array([0.1]), 0.1],
        [new Float32Array([0.1]), 0.1],
        [new BigInt64Array([-1n]), (1n << 64n) - 1n],
        [new BigUint64Array([0n]), 1n << 64n],
        [new BigUint64Array([1n]), 1],
        [new Uint8Array([1]), 1n],
        [new Uint8Array([1]), "1"],
    ]) {
        expect(view.includes(other)).toBeFalse();
        expect(view.indexOf(other)).toBe(-1);
        expect(view.lastIndexOf(other)).toBe(-1);
        expect(view.indexOf(view[0])).toBe(0);
    }
});

test("floating point searches recognize both zeros and all NaN encodings", () => {
    for (const T of [Float16Array, Float32Array, Float64Array]) {
        const view = new T(67).fill(1);
        view[2] = -0;
        view[65] = +0;
        expect(view.indexOf(+0)).toBe(2);
        expect(view.lastIndexOf(-0)).toBe(65);
        expect(view.includes(NaN)).toBeFalse();
        new Uint8Array(view.buffer, T.BYTES_PER_ELEMENT * 5, T.BYTES_PER_ELEMENT).fill(0xff);
        expect(view.includes(NaN)).toBeTrue();
        expect(view.includes(NaN, 6)).toBeFalse();
        expect(view.indexOf(NaN)).toBe(-1);
        expect(view.lastIndexOf(NaN)).toBe(-1);
    }
});

test("search bounds follow a resize during fromIndex conversion", () => {
    for (const method of ["includes", "indexOf", "lastIndexOf"]) {
        const buffer = new ArrayBuffer(8, { maxByteLength: 16 });
        const view = new Uint8Array(buffer);
        view[2] = view[7] = 9;
        const from = {
            valueOf() {
                buffer.resize(4);
                return method === "lastIndexOf" ? -1 : 0;
            },
        };
        expect(view[method](undefined, from)).toBe(method === "includes" ? true : -1);
        buffer.resize(8);
        expect(view[method](9, from)).toBe(method === "includes" ? true : 2);
    }
    const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
    const view = new Uint8Array(buffer).fill(1);
    expect(view.indexOf(0, { valueOf: () => buffer.resize(8) })).toBe(-1);
});

test("includes reads undefined after detachment only if the range is nonempty", () => {
    for (const start of [0, 4]) {
        const view = new Uint8Array(4);
        const from = {
            valueOf() {
                detachArrayBuffer(view.buffer);
                return start;
            },
        };
        expect(view.includes(undefined, from)).toBe(start === 0);
    }
});

test("searches on shared views read signed and unsigned elements", () => {
    const view = new Int32Array(new SharedArrayBuffer(32), 4, 5);
    view[0] = view[4] = -1;
    expect(view.indexOf(-1)).toBe(0);
    expect(view.lastIndexOf(-1)).toBe(4);
    expect(view.includes(0xffffffff)).toBeFalse();
});
