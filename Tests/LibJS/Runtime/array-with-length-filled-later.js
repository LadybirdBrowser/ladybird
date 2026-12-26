// An array that gets its length before its elements makes room for all of them at the first store. That must not show.

const lengths = [1, 2, 3, 7, 100, 1023, 1024, 1025, 3000];

// NB: Array.prototype.every() would skip an element that got lost.
function expectIndicesAsElements(array, length) {
    let matching = 0;
    for (let i = 0; i < length; ++i) {
        if (array[i] === i) ++matching;
    }
    expect(matching).toBe(length);
}

test("filled from the start", () => {
    for (const length of lengths) {
        const array = Array(length);
        for (let i = 0; i < length; ++i) {
            expect(i in array).toBeFalse();
            array[i] = i;
        }
        expect(array).toHaveLength(length);
        expectIndicesAsElements(array, length);
        array.push("end");
        expect(array[length]).toBe("end");
        expect(array).toHaveLength(length + 1);
    }
});

test("filled from the end", () => {
    for (const length of lengths) {
        const array = Array(length);
        for (let i = length - 1; i >= 0; --i) array[i] = i;
        expect(array).toHaveLength(length);
        expectIndicesAsElements(array, length);
    }
});

test("filled in part", () => {
    for (const length of lengths) {
        const array = Array(length);
        array[0] = "first";
        expect(array).toHaveLength(length);
        expect(Object.keys(array)).toEqual(["0"]);
        array[length + 5] = "past the end";
        expect(array).toHaveLength(length + 6);
        expect(Object.keys(array)).toEqual(["0", String(length + 5)]);
        array.length = 1;
        array.length = length;
        expect(Object.keys(array)).toEqual(["0"]);
        let visited = 0;
        array.forEach(() => ++visited);
        expect(visited).toBe(1);
    }
});
