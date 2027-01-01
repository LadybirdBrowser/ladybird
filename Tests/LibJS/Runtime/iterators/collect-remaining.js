test("toArray reads next once and starts at the position left by the getter", () => {
    const source = [10, 20, 30];
    const iterator = source.entries();
    const next = iterator.next;
    let calls = 0;
    Object.defineProperties(iterator, {
        next: {
            get() {
                ++calls;
                next.call(this);
                return next;
            },
        },
        [Symbol.iterator]: {
            get() {
                expect().fail("toArray does not call GetIterator");
            },
        },
    });
    expect(iterator.toArray()).toEqual([
        [1, 20],
        [2, 30],
    ]);
    expect(calls).toBe(1);
    source.push(40);
    expect(next.call(iterator).done).toBeTrue();
});

test("collecting partial iterators respects deletion, reinsertion and exhaustion", () => {
    const map = new Map([
        [1, "a"],
        [2, "b"],
        [3, "c"],
    ]);
    const set = new Set([1, 2, 3]);
    const keys = map.keys();
    const entries = set.entries();
    keys.next();
    entries.next();
    map.delete(1);
    map.delete(2);
    map.set(1, "x");
    set.clear();
    set.add(4);
    expect([0, ...keys]).toEqual([0, 3, 1]);
    expect(Array.from(entries)).toEqual([[4, 4]]);
    map.set(5, "d");
    set.add(5);
    expect(keys.toArray()).toEqual([]);
    expect(entries.toArray()).toEqual([]);
});

test("rest, spread and toArray collect code points and offsets, including after a surrogate pair", () => {
    const chars = "😀a\ud800😸"[Symbol.iterator]();
    const [, ...rest] = chars;
    expect(rest).toEqual(["a", "\ud800", "😸"]);
    expect(chars.next().done).toBeTrue();

    const iterator = "😀😸b"[Symbol.iterator]();
    iterator.next();
    expect(iterator.toArray()).toEqual(["😸", "b"]);
    expect([...iterator]).toEqual([]);
});

test("a hole becomes an own property and inherited getters can change the remaining length", () => {
    const array = [1, , 3];
    const result = array.values().toArray();
    expect(Object.hasOwn(result, 1)).toBeTrue();
    expect(result[1]).toBeUndefined();
    Object.setPrototypeOf(array, {
        __proto__: Array.prototype,
        get 1() {
            array.length = 2;
            return 42;
        },
    });
    expect(array.values().toArray()).toEqual([1, 42]);
});

test("typed array iterators recheck bounds and remember the view's offset and current position", () => {
    const buffer = new ArrayBuffer(16, { maxByteLength: 32 });
    const view = new Uint16Array(buffer, 4, 3);
    view.set([10, 20, 30]);
    const iterator = view.entries();
    iterator.next();
    buffer.resize(8);
    expect(() => iterator.toArray()).toThrow(TypeError);
    buffer.resize(10);
    expect([...iterator]).toEqual([
        [1, 20],
        [2, 0],
    ]);

    const big = new BigInt64Array([1n, -2n, 3n]);
    const values = big.values();
    values.next();
    expect(values.toArray()).toEqual([-2n, 3n]);
    const keys = big.keys();
    detachArrayBuffer(big.buffer);
    expect(() => Array.from(keys)).toThrow(TypeError);
});

test("spread and Array.from use the iterator method returned by a self-deleting getter", () => {
    for (const collect of [source => [...source], source => Array.from(source)]) {
        const source = new Set([1, 2]);
        Object.defineProperty(source, Symbol.iterator, {
            configurable: true,
            get() {
                delete this[Symbol.iterator];
                return () => ["replaced"].values();
            },
        });
        expect(collect(source)).toEqual(["replaced"]);
        expect(collect(source)).toEqual([1, 2]);
    }
});
