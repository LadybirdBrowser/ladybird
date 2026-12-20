test("minor collections trace stores to old objects, arrays and captured bindings", () => {
    const object = { inline: null };
    const array = Array(16384).fill(null);
    const holey = Array(128);
    holey[95] = null;
    let binding;
    function write(i) {
        object.inline = { i };
        array[12345] = { i: i + 1 };
        holey[95] = { i: i + 2 };
        binding = { i: i + 3 };
    }

    jit.prepare(write);
    for (let i = 0; i < 10; ++i) write(i);
    gc();
    for (let i = 10; i < 16; ++i) {
        if (i === 12) expect(jit.compile(write)).toBe(jit.enabled);
        write(i);
        gcYoung();
        expect(object.inline.i).toBe(i);
        expect(array[12345].i).toBe(i + 1);
        expect(holey[95].i).toBe(i + 2);
        expect(binding.i).toBe(i + 3);
    }
});

test("old owners acquire new property and element storage", () => {
    const object = {};
    const array = [];
    gc();
    for (let i = 0; i < 256; ++i) {
        object["key" + i] = { i };
        array.push({ i });
    }
    gcYoung();
    for (let i = 0; i < 256; ++i) {
        object["key" + i] = { i: i + 1 };
        array[i] = { i: i + 2 };
    }
    delete object.key0;
    array.shift();
    gcYoung();
    for (let i = 1; i < 256; ++i) {
        expect(object["key" + i].i).toBe(i + 1);
        expect(array[i - 1].i).toBe(i + 2);
    }
});

test("moving an element between cards and collecting during object initialization", () => {
    const array = Array(2048).fill(null);
    gc();
    array[64] = { x: 42 };
    array.splice(0, 512, array[64]);
    gcYoung();
    expect(array[0].x).toBe(42);

    function value() {
        gcYoung();
        return { x: 23 };
    }
    const literal = { a: 12, b: value() };
    gcYoung();
    expect(literal.b.x).toBe(23);
});

test("old Maps and Sets keep new entries and replacements across minor collections", () => {
    const map = new Map();
    const set = new Set();
    gc();
    for (let round = 0; round < 3; ++round) {
        for (let i = 0; i < 2048; ++i) {
            map.set(i, { round, i });
            set.add({ round, i });
        }
        gcYoung();
        gcYoung();
        expect(map.size).toBe(2048);
        expect(set.size).toBe(2048);
        for (const [i, value] of map) {
            expect(value.i).toBe(i);
            expect(value.round).toBe(round);
        }
        let index = 0;
        for (const value of set) {
            expect(value.i).toBe(index++);
            expect(value.round).toBe(round);
        }
        set.clear();
    }
    map.clear();
    gcYoung();
    expect(map.size).toBe(0);
    expect(set.size).toBe(0);

    // The map is the only owner of the young key.
    map.set({ id: 17 }, 42);
    gcYoung();
    const key = map.keys().next().value;
    expect(key.id).toBe(17);
    expect(map.get(key)).toBe(42);
});

test("old shapes retain their new symbol keys, cached property names and prototype transitions", () => {
    const object = { base: 1 };
    const dictionary = { base: 1, removed: 2, extra: 3 };
    delete dictionary.removed;
    gc();

    for (let i = 0; i < 32; ++i) {
        object[Symbol("key" + i)] = i;
        dictionary[Symbol("key" + i)] = i;
        Object.setPrototypeOf(object, { i });
        Object.keys(object);
        Object.keys(dictionary);
        gcYoung();
    }
    for (const value of [object, dictionary]) {
        const keys = Object.getOwnPropertySymbols(value);
        expect(keys).toHaveLength(32);
        for (let i = 0; i < keys.length; ++i) {
            expect(keys[i].description).toBe("key" + i);
            expect(value[keys[i]]).toBe(i);
        }
    }
    expect(object.i).toBe(31);
    expect(Object.keys(object)).toEqual(["base"]);
    expect(Object.keys(dictionary)).toEqual(["base", "extra"]);
});

test("every range of a large array is traced, including its partial last range", () => {
    // Large enough to use parallel marking, with objects on both sides of each range boundary.
    const array = new Array(1024 * 1024 + 17).fill(null);
    const last = array.length - 1;
    for (let i = 0; i < 8192; ++i) array[i] = { i };
    for (let i = 8192; i < last; i += 2048) {
        array[i - 1] = { i: i - 1 };
        array[i] = { i };
    }
    array[last] = { i: last };
    gc();
    for (let i = 8192; i < last; i += 2048) {
        expect(array[i - 1].i).toBe(i - 1);
        expect(array[i].i).toBe(i);
    }
    expect(array[last].i).toBe(last);

    // Change the owner and two cards of the old array without replacing its storage.
    array.extra = { i: 42 };
    array[2048] = { i: 12 };
    array[last] = { i: 123 };
    gcYoung();
    expect(array[2047].i).toBe(2047);
    expect(array[2048].i).toBe(12);
    expect(array[last].i).toBe(123);
    expect(array.extra.i).toBe(42);
});

test("minor collections trace updates to large indexed dictionaries", () => {
    const array = [];
    // A non-default property keeps the elements in dictionary storage.
    Object.defineProperty(array, 0, { value: 42 });
    for (let i = 1; i < 2048; ++i) array[i] = null;
    gc();

    function replace() {
        for (let i = 1; i < 2048; ++i) array[i] = { i };
    }
    replace();
    gcYoung();

    const others = [];
    for (let i = 0; i < 4096; ++i) others.push({ i: -1 });
    for (let i = 1; i < 2048; ++i) expect(array[i].i).toBe(i);
    for (let i = 2048; i < 4096; ++i) array[i] = { i };
    gcYoung();
    expect(array[0]).toBe(42);
    for (let i = 1; i < 4096; ++i) expect(array[i].i).toBe(i);
});
