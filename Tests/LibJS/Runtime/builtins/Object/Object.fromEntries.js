test("uses the first two elements of an entry", () => {
    const symbol = Symbol();
    const pairs = [Object.freeze(["first", 1]), Object.seal(["second", 2, 3]), { 0: symbol, 1: 4 }, ["last"]];
    const result = Object.fromEntries(pairs);
    expect(Reflect.ownKeys(result)).toEqual(["first", "second", "last", symbol]);
    expect(result.first).toBe(1);
    expect(result.second).toBe(2);
    expect(result[symbol]).toBe(4);
    expect(result.last).toBeUndefined();
});

test("gets the key and value in order before converting the key", () => {
    const log = [];
    const key = {
        toString() {
            log.push("convert key");
            return "x";
        },
    };
    const pair = {
        get 0() {
            log.push("read key");
            this[1] = 9;
            return key;
        },
    };
    const proxy = new Proxy(pair, {
        get(target, name, receiver) {
            log.push(name);
            return Reflect.get(target, name, receiver);
        },
    });
    expect(Object.fromEntries([proxy])).toEqual({ x: 9 });
    expect(log).toEqual(["0", "read key", "1", "convert key"]);
});

test("reads inherited elements of short or holey entries", () => {
    const pair = Object.setPrototypeOf([, 3], { 0: "inherited" });
    const short = Object.setPrototypeOf(["short"], { 1: 42 });
    expect(Object.fromEntries([pair, short])).toEqual({ inherited: 3, short: 42 });
});

test("duplicate names replace values in place and __proto__ is an own data property", () => {
    const symbol = Symbol();
    const result = Object.fromEntries([
        ["a", 1],
        [symbol, 2],
        ["__proto__", 3],
        [0, 4],
        ["0", 5],
        ["a", 6],
        [symbol, 7],
    ]);
    expect(Reflect.ownKeys(result)).toEqual(["0", "a", "__proto__", symbol]);
    expect(result.a).toBe(6);
    expect(result[0]).toBe(5);
    expect(result[symbol]).toBe(7);
    expect(Object.getPrototypeOf(result)).toBe(Object.prototype);
    expect(Object.getOwnPropertyDescriptor(result, "__proto__")).toEqual({
        value: 3,
        writable: true,
        enumerable: true,
        configurable: true,
    });
});

test("respects an own iterator and changes to later entries during key conversion", () => {
    const pairs = [
        [0, 0],
        [1, 1],
        [2, 2],
    ];
    pairs[Symbol.iterator] = function* () {
        yield ["own", 1];
    };
    expect(Object.fromEntries(pairs)).toEqual({ own: 1 });
    delete pairs[Symbol.iterator];
    let conversions = 0;
    pairs[1][0] = {
        toString() {
            ++conversions;
            pairs[2][1] = 33;
            pairs.push(["last", 42]);
            return "1";
        },
    };
    expect(Object.fromEntries(pairs)).toEqual({ 0: 0, 1: 1, 2: 33, last: 42 });
    expect(conversions).toBe(1);
});

test("validates every key before reusing a result shape", () => {
    const symbol = Symbol();
    const pairs = [
        ["first", 1],
        [symbol, 2],
        ["last", 3],
    ];
    const original = Object.fromEntries(pairs);
    pairs[0][1] = 4;
    pairs[1][1] = 5;
    const updated = Object.fromEntries(pairs);
    expect(updated.first).toBe(4);
    expect(updated[symbol]).toBe(5);
    expect(original.first).toBe(1);
    expect(original[symbol]).toBe(2);

    pairs[2][0] = "first";
    const duplicate = Object.fromEntries(pairs);
    expect(Reflect.ownKeys(duplicate)).toEqual(["first", symbol]);
    expect(duplicate.first).toBe(3);
    pairs[1][0] = 0;
    pairs[2][0] = "changed";
    const mixed = Object.fromEntries(pairs);
    expect(Reflect.ownKeys(mixed)).toEqual(["0", "first", "changed"]);
    expect(mixed[0]).toBe(5);
});

test("large repeated results can change their properties independently", () => {
    const pairs = Array.from({ length: 256 }, (_, i) => ["propertyName" + i, i]);
    const first = Object.fromEntries(pairs);
    const second = Object.fromEntries(pairs);
    delete first.propertyName6;
    first.replacement = true;
    Object.freeze(second);
    const third = Object.fromEntries(pairs);
    expect(Object.keys(third)).toEqual(pairs.map(pair => pair[0]));
    expect(second.propertyName6).toBe(6);
    expect(third.propertyName6).toBe(6);
    expect(third.replacement).toBeUndefined();
    third.propertyName6 = "new";
    expect(third.propertyName6).toBe("new");
    expect(second.propertyName6).toBe(6);
});

test("builds consecutive indices from numbers and canonical index strings", () => {
    const pairs = Array.from({ length: 256 }, (_, i) => [i % 2 ? String(i) : i, { i }]);
    const result = Object.fromEntries(pairs);
    expect(Array.isArray(result)).toBeFalse();
    expect(Object.keys(result)).toHaveLength(pairs.length);
    for (let i = 0; i < pairs.length; ++i) expect(result[i]).toBe(pairs[i][1]);
    expect(result.length).toBeUndefined();
    result[0] = 77;
    expect(pairs[0][1].i).toBe(0);
    expect(
        Object.fromEntries([
            [0, 3],
            ["01", 4],
            ["2", 5],
        ])
    ).toEqual({ 0: 3, "01": 4, 2: 5 });
});
