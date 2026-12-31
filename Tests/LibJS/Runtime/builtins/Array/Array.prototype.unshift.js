test("length is 1", () => {
    expect(Array.prototype.unshift).toHaveLength(1);
});

describe("normal behavior", () => {
    test("no argument", () => {
        var a = ["hello"];
        expect(a.unshift()).toBe(1);
        expect(a).toEqual(["hello"]);
    });

    test("single argument", () => {
        var a = ["hello"];
        expect(a.unshift("friends")).toBe(2);
        expect(a).toEqual(["friends", "hello"]);
    });

    test("multiple arguments", () => {
        var a = ["friends", "hello"];
        expect(a.unshift(1, 2, 3)).toBe(5);
        expect(a).toEqual([1, 2, 3, "friends", "hello"]);
    });

    test("moves holes with the other elements", () => {
        const array = [, 1, , 3];
        expect(array.unshift("a", "b")).toBe(6);
        expect([...array]).toEqual(["a", "b", undefined, 1, undefined, 3]);
        expect(Object.keys(array)).toEqual(["0", "1", "3", "5"]);
    });

    test("copies inherited elements and leaves trailing holes", () => {
        const array = [0, , 2];
        array.length = 100;
        Object.setPrototypeOf(array, { 1: "inherited" });
        expect(Array.prototype.unshift.call(array, "a")).toBe(101);
        expect(array[2]).toBe("inherited");
        expect(array[3]).toBe(2);
        expect(Object.keys(array)).toEqual(["0", "1", "2", "3"]);
    });
});
