// Gets with megamorphic caches share a check that their base is an object, and still have to work for other values.
const objects = [];
for (let i = 0; i < 40; ++i) {
    const object = { [`filler${i}`]: i };
    object.first = i;
    object.second = i + 1;
    objects.push(object);
}

test("getting properties of objects, then of other values", () => {
    const get = value => [value.first, value.second, value.constructor];

    for (let i = 0; i < 4000; ++i) {
        const index = i % objects.length;
        expect(get(objects[index])[1]).toBe(index + 1);
    }
    expect(get("string")).toEqual([undefined, undefined, String]);
    expect(get(1.5)).toEqual([undefined, undefined, Number]);
    expect(get(true)).toEqual([undefined, undefined, Boolean]);
    expect(get(Symbol.iterator)).toEqual([undefined, undefined, Symbol]);
    expect(() => get(null)).toThrow(TypeError);
    expect(() => get(undefined)).toThrow(TypeError);
    for (let i = 0; i < 4000; ++i) {
        const index = i % objects.length;
        expect(get(objects[index])[0]).toBe(index);
        expect(get(index)[2]).toBe(Number);
    }
});
