test("length is 1", () => {
    expect(Array.prototype.indexOf).toHaveLength(1);
});

test("basic functionality", () => {
    var array = ["hello", "friends", 1, 2, false];

    expect(array.indexOf("hello")).toBe(0);
    expect(array.indexOf("friends")).toBe(1);
    expect(array.indexOf(false)).toBe(4);
    expect(array.indexOf(false, 2)).toBe(4);
    expect(array.indexOf(false, -2)).toBe(4);
    expect(array.indexOf(1)).toBe(2);
    expect(array.indexOf(1, 1000)).toBe(-1);
    expect(array.indexOf(1, -1000)).toBe(2);
    expect(array.indexOf("serenity")).toBe(-1);
    expect(array.indexOf(false, -1)).toBe(4);
    expect(array.indexOf(2, -1)).toBe(-1);
    expect(array.indexOf(2, -2)).toBe(3);
    expect([].indexOf("serenity")).toBe(-1);
    expect([].indexOf("serenity", 10)).toBe(-1);
    expect([].indexOf("serenity", -10)).toBe(-1);
    expect([].indexOf()).toBe(-1);
    expect([undefined].indexOf()).toBe(0);
});

test("strict equality for every type of search element", () => {
    var object = {};
    var symbol = Symbol("friends");
    var array = [{}, object, null, undefined, true, symbol, 1n, "hello friends", 1, -0, NaN, object];

    expect(array.indexOf(object)).toBe(1);
    expect(array.indexOf(object, 2)).toBe(11);
    expect(array.indexOf({})).toBe(-1);
    expect(array.indexOf(null)).toBe(2);
    expect(array.indexOf(undefined)).toBe(3);
    expect(array.indexOf(true)).toBe(4);
    expect(array.indexOf(false)).toBe(-1);
    expect(array.indexOf(symbol)).toBe(5);
    expect(array.indexOf(Symbol("friends"))).toBe(-1);
    expect(array.indexOf(BigInt(1))).toBe(6);
    expect(array.indexOf(["hello ", "friends"].join(""))).toBe(7);
    expect(array.indexOf(0.5 * 2)).toBe(8);
    expect(array.indexOf(0)).toBe(9);
    expect(array.indexOf(NaN)).toBe(-1);
});

test("fromIndex side effects can mutate array length", () => {
    var array = ["hello", "friends"];
    var fromIndex = {
        valueOf() {
            array.pop();
            return 0;
        },
    };

    expect(array.indexOf("friends", fromIndex)).toBe(-1);
});

test("fromIndex side effects can grow array past captured length", () => {
    var array = ["hello", "friends"];
    var fromIndex = {
        valueOf() {
            array.push("serenity");
            return 0;
        },
    };

    expect(array.indexOf("serenity", fromIndex)).toBe(-1);
});

test("fromIndex side effects can mutate packed array elements", () => {
    var array = ["hello", "friends"];
    var fromIndex = {
        valueOf() {
            array[1] = "serenity";
            return 0;
        },
    };

    expect(array.indexOf("serenity", fromIndex)).toBe(1);
});

test("fromIndex side effects can make prototype indexed properties observable", () => {
    var array = ["hello", "friends"];
    var fromIndex = {
        valueOf() {
            delete array[1];
            Array.prototype[1] = "serenity";
            return 0;
        },
    };

    try {
        expect(array.indexOf("serenity", fromIndex)).toBe(1);
    } finally {
        delete Array.prototype[1];
    }
});

test("out-of-range fromIndex is not converted to an integer type", () => {
    expect([1].indexOf(1, 1e300)).toBe(-1);
});

test("searches find the first match across groups, tails and holes", () => {
    const object = {};
    const array = new Array(26).fill(1);
    array[8] = array[18] = array[25] = object;
    array[9] = -0;
    array[10] = NaN;
    delete array[11];
    array[12] = undefined;

    expect(array.indexOf(object)).toBe(8);
    expect(array.indexOf(object, 9)).toBe(18);
    expect(array.indexOf(object, 19)).toBe(25);
    expect(array.indexOf(0)).toBe(9);
    expect(array.indexOf(NaN)).toBe(-1);
    expect(array.includes(NaN)).toBeTrue();
    expect(array.indexOf(undefined)).toBe(12);
    expect(array.includes(undefined)).toBeTrue();
});
