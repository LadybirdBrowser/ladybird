test("length is 1", () => {
    expect(Array.prototype.filter).toHaveLength(1);
});

describe("errors", () => {
    test("callback must be a function", () => {
        expect(() => {
            [].filter(undefined);
        }).toThrowWithMessage(TypeError, "undefined is not a function");
    });
});

describe("normal behavior", () => {
    test("never calls callback with empty array", () => {
        var callbackCalled = 0;
        expect(
            [].filter(() => {
                callbackCalled++;
            })
        ).toEqual([]);
        expect(callbackCalled).toBe(0);
    });

    test("calls callback once for every item", () => {
        var callbackCalled = 0;
        expect(
            [1, 2, 3].filter(() => {
                callbackCalled++;
            })
        ).toEqual([]);
        expect(callbackCalled).toBe(3);
    });

    test("can filter based on callback return value", () => {
        var evenNumbers = [0, 1, 2, 3, 4, 5, 6, 7].filter(x => x % 2 === 0);
        expect(evenNumbers).toEqual([0, 2, 4, 6]);

        var fruits = [
            "Apple",
            "Banana",
            "Blueberry",
            "Grape",
            "Mango",
            "Orange",
            "Peach",
            "Pineapple",
            "Raspberry",
            "Watermelon",
        ];
        const filterItems = (arr, query) => {
            return arr.filter(el => el.toLowerCase().indexOf(query.toLowerCase()) !== -1);
        };
        expect(filterItems(fruits, "Berry")).toEqual(["Blueberry", "Raspberry"]);
        expect(filterItems(fruits, "P")).toEqual(["Apple", "Grape", "Peach", "Pineapple", "Raspberry"]);
    });
});

test("filter defines own elements and respects changes to the result length descriptor", () => {
    const input = [1, 2];
    const output = [];
    Object.setPrototypeOf(output, {
        set 0(value) {
            throw new Error("filter must ignore inherited setters");
        },
    });
    input.constructor = {
        [Symbol.species]: function () {
            return output;
        },
    };
    expect(() => {
        input.filter(value => {
            if (value === 2) Object.defineProperty(output, "length", { writable: false });
            return true;
        });
    }).toThrow(TypeError);
    expect(output[0]).toBe(1);
    expect(output.length).toBe(1);
});
