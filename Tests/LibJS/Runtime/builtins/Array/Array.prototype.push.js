test("length is 1", () => {
    expect(Array.prototype.push).toHaveLength(1);
});

describe("normal behavior", () => {
    test("no argument", () => {
        var a = ["hello"];
        expect(a.push()).toBe(1);
        expect(a).toEqual(["hello"]);
    });

    test("first element of an array with named properties", () => {
        const a = [];
        a.x = 1;
        a.y = 2;
        expect(a.push(3, 4)).toBe(2);
        expect(a[0]).toBe(3);
        expect(a[1]).toBe(4);
        expect(a.x).toBe(1);
        expect(a.y).toBe(2);
    });

    test("single argument", () => {
        var a = ["hello"];
        expect(a.push("friends")).toBe(2);
        expect(a).toEqual(["hello", "friends"]);
    });

    test("multiple arguments", () => {
        var a = ["hello", "friends"];
        expect(a.push(1, 2, 3)).toBe(5);
        expect(a).toEqual(["hello", "friends", 1, 2, 3]);
    });
});

test("uses ordinary Set semantics for appended elements", () => {
    var setter_calls = [];
    Object.defineProperty(Array.prototype, 2, {
        set(value) {
            setter_calls.push(value);
        },
        configurable: true,
    });

    try {
        var a = [1, 2];
        expect(a.push(3)).toBe(3);
        expect(setter_calls).toEqual([3]);
        expect(a.hasOwnProperty(2)).toBeFalse();
        expect(a.length).toBe(3);
    } finally {
        delete Array.prototype[2];
    }
});

test("an inherited setter can handle the first element", () => {
    const a = [];
    let received;
    Object.defineProperty(Array.prototype, 0, {
        set(value) {
            received = value;
        },
        configurable: true,
    });
    try {
        a.push(42);
    } finally {
        delete Array.prototype[0];
    }
    expect(received).toBe(42);
    expect(a.hasOwnProperty(0)).toBeFalse();
    expect(a.length).toBe(1);
});

test("throws when appending to a non-extensible packed array", () => {
    var a = Object.preventExtensions([1, 2]);
    expect(() => {
        a.push(3);
    }).toThrow(TypeError);
    expect(a).toEqual([1, 2]);
});

test("named properties survive the first append and subsequent growth", () => {
    const array = [];
    array.first = "first";
    array.second = "second";
    array.third = "third";
    for (let i = 0; i < 64; ++i) {
        expect(array.push(i)).toBe(i + 1);
        expect(array[i]).toBe(i);
    }
    delete array[2];
    array.push(64);
    expect(2 in array).toBeFalse();
    expect(array[64]).toBe(64);
    expect(array.first).toBe("first");
    expect(array.second).toBe("second");
    expect(array.third).toBe("third");
});

test("pushing onto a plain object preserves its named properties", () => {
    const object = { first: 1, second: 2, third: 3 };
    expect(Array.prototype.push.call(object, "a", "b")).toBe(2);
    expect(object).toEqual({ 0: "a", 1: "b", first: 1, second: 2, third: 3, length: 2 });
});

test("the first append to a one-element array keeps both values alive", () => {
    const values = Object.values({ key: { id: 1 } });
    gc();
    values.push({ id: 2 });
    gcYoung();
    expect(values[0].id).toBe(1);
    expect(values[1].id).toBe(2);
});
