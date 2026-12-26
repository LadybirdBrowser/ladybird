// NB: The array gets storage for all of its elements with the first store.
function arrayWithHoles(length = 8) {
    const array = new Array(length);
    array[0] = "first";
    return array;
}

function store(array, index, value) {
    "use strict";
    array[index] = value;
}

test("stores fill the holes of an array", () => {
    const array = arrayWithHoles();
    for (let i = 1; i < array.length; ++i) {
        expect(i in array).toBeFalse();
        store(array, i, i);
        expect(array.hasOwnProperty(i)).toBeTrue();
        expect(array[i]).toBe(i);
        expect(array).toHaveLength(8);
    }
    expect(array).toEqual(["first", 1, 2, 3, 4, 5, 6, 7]);
    store(array, 8, 8);
    expect(array).toHaveLength(9);
});

test("holes fill in any order", () => {
    const array = arrayWithHoles();
    for (const index of [7, 3, 5, 1, 6, 2, 4]) store(array, index, index);
    expect(array).toEqual(["first", 1, 2, 3, 4, 5, 6, 7]);
});

test("a setter on the prototype chain gets the store", () => {
    const stored = [];
    const prototype = Object.create(Array.prototype);
    Object.defineProperty(prototype, 3, {
        set(value) {
            stored.push(value);
        },
    });
    const array = Object.setPrototypeOf(arrayWithHoles(), prototype);
    store(array, 3, "stored");
    store(array, 4, "own");
    expect(stored).toEqual(["stored"]);
    expect(array.hasOwnProperty(3)).toBeFalse();
    expect(array[4]).toBe("own");
});

test("a read-only element on the prototype chain rejects the store", () => {
    const array = Object.setPrototypeOf(arrayWithHoles(), Object.freeze([0, 1, 2, 3]));
    expect(() => store(array, 3, "stored")).toThrow(TypeError);
    expect(array.hasOwnProperty(3)).toBeFalse();
});

test("a proxy on the prototype chain gets the store", () => {
    const keys = [];
    const prototype = new Proxy(Array.prototype, {
        set(target, key) {
            keys.push(key);
            return true;
        },
    });
    const array = Object.setPrototypeOf(arrayWithHoles(), prototype);
    store(array, 2, "stored");
    expect(keys).toEqual(["2"]);
    expect(array.hasOwnProperty(2)).toBeFalse();
});

test("a typed array on the prototype chain takes the store", () => {
    // [[Set]] of a typed array does nothing for an index that is not valid.
    const array = Object.setPrototypeOf(arrayWithHoles(), new Uint8Array(2));
    store(array, 5, 1);
    expect(array.hasOwnProperty(5)).toBeFalse();
});

test("an array without a prototype", () => {
    const array = Object.setPrototypeOf(arrayWithHoles(), null);
    store(array, 2, "stored");
    expect(array[2]).toBe("stored");
});

test("arrays that are not extensible keep their holes", () => {
    for (const restrict of [Object.preventExtensions, Object.seal, Object.freeze]) {
        const array = restrict(arrayWithHoles());
        expect(() => store(array, 3, "stored")).toThrow(TypeError);
        expect(3 in array).toBeFalse();
    }
});

test("arrays whose length is not writable", () => {
    const array = Object.defineProperty(arrayWithHoles(), "length", { writable: false });
    store(array, 3, "stored");
    expect(array[3]).toBe("stored");
    expect(() => store(array, 8, "stored")).toThrow(TypeError);
    expect(array).toHaveLength(8);
});

test("a setter that Object.prototype gets later", () => {
    const array = arrayWithHoles();
    store(array, 1, 1);
    let stored = null;
    Object.defineProperty(Object.prototype, 2, {
        set(value) {
            stored = value;
        },
        configurable: true,
    });
    try {
        store(array, 2, "stored");
    } finally {
        delete Object.prototype[2];
    }
    expect(stored).toBe("stored");
    expect(array.hasOwnProperty(2)).toBeFalse();
    store(array, 2, 2);
    expect(array[2]).toBe(2);
});
