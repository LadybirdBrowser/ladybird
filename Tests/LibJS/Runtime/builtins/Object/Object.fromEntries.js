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
