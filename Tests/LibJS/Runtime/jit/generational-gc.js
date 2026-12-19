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
