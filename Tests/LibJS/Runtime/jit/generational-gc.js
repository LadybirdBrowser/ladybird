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

test("a polymorphic store to an old object through a setter or a data property", () => {
    class Box {
        set value(value) {
            this.stored = value;
        }
    }

    const box = new Box();
    box.stored = null;
    const plain = { value: null };
    function store(object, i) {
        object.value = { i };
    }

    jit.prepare(store);
    for (let i = 0; i < 20; ++i) store(i % 2 ? box : plain, i);
    gc();
    expect(jit.compile(store)).toBe(jit.enabled);
    store(box, 42);
    gcYoung();
    expect(box.stored.i).toBe(42);
    store(plain, 43);
    gcYoung();
    expect(plain.value.i).toBe(43);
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

test("filling old arrays remembers new values in existing and newly allocated storage", () => {
    const packed = Array(8192).fill(null);
    const holey = Array(8192);
    gc();
    packed.fill({ x: 1 });
    holey.fill({ x: 2 });
    gcYoung();
    expect(packed[127].x).toBe(1);
    expect(holey[4095].x).toBe(2);
    packed.fill({ x: 3 });
    holey.fill({ x: 4 });
    gcYoung();
    expect(packed[0].x).toBe(3);
    expect(holey[8191].x).toBe(4);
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

test("allocating into gaps between old objects across collections", () => {
    const objects = [];
    function fillGaps(start, end) {
        for (let i = start; i < end; ++i) {
            if (!objects[i]) objects[i] = { index: i, next: objects[i - 1] };
        }
    }
    jit.prepare(fillGaps);
    for (let i = 0; i < 32; ++i) fillGaps(i * 128, (i + 1) * 128);
    expect(jit.compile(fillGaps)).toBe(jit.enabled);
    for (let i = 0; i < objects.length; ++i) {
        if (i % 4 === 3) objects[i].next = null;
        else objects[i] = null;
    }
    gc();
    fillGaps(0, 511);
    gcYoung();
    fillGaps(511, objects.length);
    gcYoung();
    for (let i = 0; i < objects.length; ++i) {
        expect(objects[i].index).toBe(i);
        expect(objects[i].next).toBe(i % 4 === 3 ? null : objects[i - 1]);
    }
});

test("old WeakMaps keep a chain of young keys and values alive across minor collections", () => {
    const first = new WeakMap();
    const second = new WeakMap();
    const key = {};
    gc();
    function replace(i) {
        const intermediate = { index: i };
        second.set(intermediate, { value: i + 1 });
        first.set(key, intermediate);
    }
    for (let i = 0; i < 8; ++i) {
        replace(i);
        gcYoung();
        expect(first.get(key).index).toBe(i);
        expect(second.get(first.get(key)).value).toBe(i + 1);
    }
});

test("a single cell anywhere in a group of numbers keeps its value alive", () => {
    // Each range starts with numbers, then has a cell in a different position in a group of 32 values.
    const array = new Array(32 * 2048 + 35).fill(-1.5);
    for (let i = 0; i < 32; ++i) array[i * 2048 + 1024 + i] = { i };
    array[array.length - 1] = { i: 32 };

    gcYoung();
    gc();

    for (let i = 0; i < 32; ++i) expect(array[i * 2048 + 1024 + i].i).toBe(i);
    expect(array[array.length - 1].i).toBe(32);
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

test("growing and replacing an array's large storage between collections", () => {
    const array = [];
    const marker = {};
    for (let round = 0; round < 4; ++round) {
        const size = 1600 << (2 * round);
        while (array.length < size) {
            const index = array.length;
            array.push(index % 97 === 0 ? marker : index);
        }
        if (round % 2 === 0) gc();
        else gcYoung();
        for (let index = 0; index < size; index += 97) {
            expect(array[index]).toBe(marker);
            expect(array[index + 1]).toBe(index + 1);
        }
    }

    // Converting the dense elements to a dictionary replaces the buffer one last time.
    Object.defineProperty(array, 0, { writable: false });
    gcYoung();
    expect(array[0]).toBe(marker);
    expect(array[97 * 1000]).toBe(marker);
    expect(array.length).toBe(102400);
    expect(array[102399]).toBe(102399);
});

test("truncating and regrowing old arrays preserves the prefix and clears removed values", () => {
    const marker = {};
    for (const holey of [false, true]) {
        const array = Array(65536).fill(marker);
        if (holey) delete array[5];
        gc();

        for (const length of [8193, 500, 0]) {
            array.length = length;
            gcYoung();
            expect(array.length).toBe(length);
            if (length !== 0) {
                expect(array[length - 1]).toBe(marker);
                expect(5 in array).toBe(!holey);
            }

            array.length = 65536;
            expect(length in array).toBeFalse();
            expect(length + 1 in array).toBeFalse();
            expect(65535 in array).toBeFalse();
            for (let i = length; i < array.length; ++i) array[i] = marker;
            array[65000] = { length };
            gcYoung();
            expect(array[65000].length).toBe(length);
            expect(array[65535]).toBe(marker);
            gc();
        }
    }
});

test("popping and shifting old arrays preserves young values across shrinking storage", () => {
    for (const shift of [false, true]) {
        const array = Array.from({ length: 4096 }, (_, index) => index).slice();
        gc();
        array[shift ? 4095 : 0] = { kept: true };
        for (let i = 0; i < 3840; ++i) {
            const removed = shift ? array.shift() : array.pop();
            if (removed !== (shift ? i : 4095 - i)) throw new Error("wrong element removed");
        }
        gcYoung();
        expect(array.length).toBe(256);
        expect(array[shift ? 255 : 0].kept).toBeTrue();
        array.length = 4096;
        expect(256 in array).toBeFalse();
        expect(4095 in array).toBeFalse();
    }
});

test("shifting a hole past the end of storage clears the last stored element", () => {
    const array = Array.from({ length: 4096 }, (_, index) => index).slice();
    array.length = 8192;
    expect(array.shift()).toBe(0);
    expect(array[4094]).toBe(4095);
    expect(4095 in array).toBeFalse();
    expect(array.length).toBe(8191);
});

test("appends across an in-place growth of old storage remember the new values", () => {
    for (const [start, end] of [
        [4096, 24576],
        [98304, 196608],
    ]) {
        const array = Array(start).fill(null);
        gc();
        for (let i = start; i < end; ++i) array.push({ i });
        gcYoung();
        expect(array[start - 1]).toBeNull();
        for (let i = start; i < end; i += 83) expect(array[i].i).toBe(i);
        expect(array[end - 1].i).toBe(end - 1);
    }
});

test("indexed loads after a call use the replacement storage", () => {
    function readAcrossCall(array, callback) {
        const before = array[4095];
        callback(array);
        return before.value + array[4095].value;
    }

    function replace(array) {
        array.length = 0;
        gcYoung();
        for (let i = 0; i < 4096; ++i) array.push({ value: i });
    }

    const array = Array(4096).fill({ value: 4095 });
    jit.prepare(readAcrossCall);
    for (let i = 0; i < 10; ++i) expect(readAcrossCall(array, replace)).toBe(8190);
    gc();
    expect(jit.compile(readAcrossCall)).toBe(jit.enabled);
    array[4095] = { value: 1 };
    expect(readAcrossCall(array, replace)).toBe(4096);
});
