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

test("uses live map entries in order and observes custom iterators", () => {
    const map = new Map([
        ["a", 1],
        ["b", 2],
        ["c", 3],
    ]);
    map.delete("b");
    map.set("b", 42);
    const result = Object.fromEntries(map);
    expect(Object.keys(result)).toEqual(["a", "c", "b"]);
    expect(result.b).toBe(42);
    map[Symbol.iterator] = function* () {
        yield ["other", 5];
    };
    expect(Object.fromEntries(map)).toEqual({ other: 5 });
});

test("observes map changes made by key conversion and closes on errors", () => {
    const map = new Map();
    map.set("first", 1);
    map.set(
        {
            toString() {
                map.delete("removed");
                map.set("added", 4);
                return "middle";
            },
        },
        2
    );
    map.set("removed", 3);
    expect(Object.fromEntries(map)).toEqual({ first: 1, middle: 2, added: 4 });

    const badKey = {
        toString() {
            throw new RangeError();
        },
    };
    const source = new Map([
        ["first", 1],
        [badKey, 2],
        ["last", 3],
    ]);
    const prototype = Object.getPrototypeOf(source.entries());
    let remaining;
    prototype.return = function () {
        remaining = this.next().value;
        return {};
    };
    try {
        expect(() => Object.fromEntries(source)).toThrow(RangeError);
    } finally {
        delete prototype.return;
    }
    expect(remaining).toEqual(["last", 3]);
});

test("uses a Set's live values and falls back before observable reads", () => {
    const removed = ["removed", 0];
    const set = new Set([removed, ["first", 1], ["second", 2], ["first", 3]]);
    set.delete(removed);
    expect(Object.fromEntries(set)).toEqual({ first: 3, second: 2 });

    let reads = 0;
    set.add({
        get 0() {
            ++reads;
            set.add(["added", 5]);
            return "third";
        },
        1: 4,
    });
    expect(Object.fromEntries(set)).toEqual({ first: 3, second: 2, third: 4, added: 5 });
    expect(reads).toBe(1);

    set[Symbol.iterator] = function* () {
        yield ["other", 6];
    };
    expect(Object.fromEntries(set)).toEqual({ other: 6 });
});

test("consumes only the remaining Map and Set entries and leaves iterators done", () => {
    const map = new Map([
        ["a", 1],
        ["b", 2],
        ["c", 3],
    ]);
    const entries = map.entries();
    entries.next();
    map.delete("b");
    map.set("b", 4);
    const result = Object.fromEntries(entries);
    expect(Object.keys(result)).toEqual(["c", "b"]);
    expect(result.b).toBe(4);
    map.set("d", 5);
    expect(entries.next().done).toBeTrue();
    expect(Object.fromEntries(entries)).toEqual({});

    const set = new Set(["a", "b", "c"]);
    const pairs = set.entries();
    pairs.next();
    set.clear();
    set.add("d");
    expect(Object.fromEntries(pairs)).toEqual({ d: "d" });
    set.add("e");
    expect(pairs.next().done).toBeTrue();

    const pairMap = new Map([
        [
            ["key", 1],
            ["value", 2],
        ],
    ]);
    expect(Object.fromEntries(pairMap.keys())).toEqual({ key: 1 });
    expect(Object.fromEntries(pairMap.values())).toEqual({ value: 2 });
    expect(Object.fromEntries(new Set(pairMap.values()).values())).toEqual({ value: 2 });
});

test("an entry iterator advances only as far as a failing key conversion", () => {
    const key = {
        toString() {
            throw new RangeError();
        },
    };
    const entries = new Map([
        ["a", 1],
        [key, 2],
        ["c", 3],
    ]).entries();
    expect(() => Object.fromEntries(entries)).toThrow(RangeError);
    expect(entries.next().value).toEqual(["c", 3]);

    const custom = new Set([["x", 1]]).values();
    let done = false;
    custom.next = function () {
        const result = { done, value: ["y", 2] };
        done = true;
        return result;
    };
    expect(Object.fromEntries(custom)).toEqual({ y: 2 });
});
