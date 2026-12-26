// Runs often enough for the loop to be compiled.
function collect(iterable, visit = () => {}) {
    const values = [];
    for (const value of iterable) {
        values.push(value);
        visit(value, values.length);
    }
    return values;
}

function repeat(callback) {
    for (let i = 0; i < 200; ++i) callback();
}

test("visits the elements of every kind of typed array", () => {
    const constructors = [
        Uint8Array,
        Uint8ClampedArray,
        Uint16Array,
        Uint32Array,
        Int8Array,
        Int16Array,
        Int32Array,
        Float32Array,
        Float64Array,
    ];
    repeat(() => {
        for (const constructor of constructors) {
            expect(collect(new constructor([1, 2, 3]))).toEqual([1, 2, 3]);
            expect(collect(new constructor())).toEqual([]);
        }
        expect(collect(new Uint32Array([4294967295]))).toEqual([4294967295]);
        expect(collect(new Float64Array([0.5, NaN]))).toEqual([0.5, NaN]);
        expect(collect(new BigInt64Array([1n, -2n]))).toEqual([1n, -2n]);
        expect(collect([1, 2])).toEqual([1, 2]);
    });
});

test("spreads and destructures", () => {
    repeat(() => {
        const array = new Uint8Array([1, 2, 3, 4]);
        expect([...array]).toEqual([1, 2, 3, 4]);
        const [first, , ...rest] = array;
        expect(first).toBe(1);
        expect(rest).toEqual([3, 4]);
        const [a, b] = new Uint8Array(1);
        expect(a).toBe(0);
        expect(b).toBeUndefined();
    });
});

test("sees writes and a length that changes during the iteration", () => {
    repeat(() => {
        const written = new Uint8Array([1, 2, 3]);
        expect(collect(written, () => written.fill(9))).toEqual([1, 9, 9]);

        const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
        const tracking = new Uint8Array(buffer);
        expect(collect(tracking, (_, count) => count === 2 && buffer.resize(2))).toEqual([0, 0]);
        expect(collect(tracking, (_, count) => count === 1 && buffer.resize(3))).toEqual([0, 0, 0]);
    });
});

test("throws when the array goes out of bounds", () => {
    repeat(() => {
        const detached = new Uint8Array(4);
        let visited = 0;
        expect(() => {
            collect(detached, () => {
                ++visited;
                detached.buffer.transfer();
            });
        }).toThrow(TypeError);
        expect(visited).toBe(1);
        expect(() => collect(detached)).toThrow(TypeError);

        const buffer = new ArrayBuffer(4, { maxByteLength: 8 });
        const fixed = new Uint8Array(buffer, 0, 4);
        expect(() => collect(fixed, () => buffer.resize(1))).toThrow(TypeError);
    });
});

test("uses an iterator method of the array itself", () => {
    repeat(() => {
        const array = new Uint8Array(2);
        array[Symbol.iterator] = function* () {
            yield "own";
        };
        expect(collect(array)).toEqual(["own"]);
    });
});

// NB: This changes the prototype of array iterators, so it comes last.
test("calls a return method that appears during the iteration", () => {
    const prototype = Object.getPrototypeOf([][Symbol.iterator]());
    const rest = [];
    for (const value of new Uint8Array([1, 2, 3])) {
        prototype.return = function () {
            rest.push(...this);
            return {};
        };
        break;
    }
    delete prototype.return;
    expect(rest).toEqual([2, 3]);
});
