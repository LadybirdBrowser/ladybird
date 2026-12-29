function compiled(f, ...warmupArguments) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmupArguments);
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

test("counted loops stay within their bounds without bounds checks", () => {
    const fill = compiled(
        new Function(
            "heap",
            "start",
            "step",
            "end",
            `let i = start | 0, count = 0;
            do {
                heap[i] = (heap[i] | 0) + 1;
                count = (count + 1) | 0;
                i = (i + step) | 0;
            } while ((i | 0) != (end | 0) && count < 100);
            return count;`
        ),
        new Int32Array(16),
        0,
        1,
        16
    );
    const heap = new Int32Array(16);
    expect(fill(heap, 0, 1, 16)).toBe(16);
    expect(Array.from(heap)).toEqual(new Array(16).fill(1));
    // NB: A step that jumps over the bound runs past the array.
    const small = new Int32Array(4);
    expect(fill(small, 1, 2, 4)).toBe(100);
    expect(Array.from(small)).toEqual([0, 1, 0, 1]);
});

test("loops with constant bounds handle every start", () => {
    const sum = compiled(
        new Function(
            "heap",
            "start",
            `let i = start | 0, total = 0;
            do {
                total = (total + (heap[i] | 0)) | 0;
                i = (i + 1) | 0;
            } while ((i | 0) != 8);
            return total;`
        ),
        new Int32Array([1, 2, 3, 4, 5, 6, 7, 8]),
        0
    );
    const heap = new Int32Array([1, 2, 3, 4, 5, 6, 7, 8]);
    expect(sum(heap, 0)).toBe(36);
    expect(sum(heap, 5)).toBe(21);
    expect(sum(heap, -2)).toBe(36);
    expect(sum(heap, 7)).toBe(8);
});

test("loops entered in the middle by on-stack replacement keep their checks", () => {
    const heap = new Int32Array(64);
    let total = 0;
    for (let round = 0; round < 3; ++round) {
        let i = round === 2 ? 60 : 0;
        do {
            heap[i] = i;
            total = (total + heap[i]) | 0;
            i = (i + 1) | 0;
        } while ((i | 0) != 64);
    }
    expect(total).toBe(2016 + 2016 + (60 + 61 + 62 + 63));
});

test("scaled indices keep their arithmetic where it may overflow", () => {
    const body = `let i = start | 0, n = 0, total = 0;
        do {
            total = (total + (heap[(8 + (i << 2)) >> 2] | 0)) | 0;
            i = (i + 1) | 0;
            n = (n + 1) | 0;
        } while ((n | 0) != 4);
        return total;`;
    const read = compiled(new Function("heap", "start", body), new Int32Array(6), 0);
    const expected = new Function("heap", "start", body);
    const heap = new Int32Array([1, 2, 3, 4, 5, 6]);
    // NB: `i << 2` overflows for some of these starts, and wraps around.
    for (const start of [0, 1, 0x3ffffffe, 0x3fffffff, -0x40000000, -3, 0x7ffffffe])
        expect(read(heap, start)).toBe(expected(heap, start));
});

test("checks of the same base leave the checks they do not cover", () => {
    const heap = new Int32Array(64).map((_, index) => index + 1);
    const cases = [
        // A shift as an unsigned number makes a negative index a large one.
        ["const a = heap[(i + 4) | 0]; return [a, heap[((i >>> 2) + 1) | 0]];", 0, -4, [1, undefined]],
        // The last index that the first access allows is one past the end for the second.
        ["const a = heap[(i - 193) | 0]; return [a, heap[i >> 2]];", 200, 256, [64, undefined]],
        // Only one arm of the branch checks the index.
        ["let a = 0; if (i & 1) a = heap[i]; return [a, heap[i]];", 1, 64, [0, undefined]],
        // The sum does not overflow, but may be one past the end.
        ["const a = heap[i & 63]; return [a, heap[(i & 63) + 1]];", 0, 63, [64, undefined]],
    ];
    for (const [body, inside, past, expected] of cases) {
        // NB: The array has to be a constant for the JIT to know its length.
        const read = new Function("heap", `return function (i) { i |= 0; ${body} }`)(heap);
        expect(compiled(read, inside)(past)).toEqual(expected);
    }
});

test("indices at the end of long chains of arithmetic", () => {
    const steps = 40000;
    for (const step of ["t = (t + x) | 0;", "t = (x + t) | 0;"]) {
        const makeRead = new Function(
            "heap",
            `return function (x, i) {
                x |= 0;
                let t = i & 1023;
                ${step.repeat(steps)}
                return heap[t >> 2];
            };`
        );
        const heap = new Int32Array(1024).map((_, index) => index);
        const read = compiled(makeRead(heap), 0, 4);
        expect(read(0, 40)).toBe(10);
        expect(read(1, 40)).toBe(undefined);
    }
});

test("groups of elements that the end of the array cuts off", () => {
    const makers = [length => new Array(length).fill(1), length => new Int32Array(length).fill(1)];
    const bodies = [
        "const j = i * 4; return [a[j], a[j + 1], a[j + 2], a[j + 3]];",
        "const j = i << 2; const first = a[j]; return all ? [first, a[j + 3]] : [first];",
        "const j = i << 1; a[j] = 2; a[j + 1] = 2; return [a[j], a[j + 1]];",
        "const j = i * 2, zero = a[0]; const first = all ? a[j] : 0; return [zero, first, a[j + 1]];",
        "const j = i * 2, k = i * 4; return [a[j], a[j + 1], a[k], a[k + 1], a[k + 2], a[k + 3]];",
    ];
    for (const make of makers) {
        for (const body of bodies) {
            const source = ["a", "i", "all", body];
            for (let length = 1; length <= 9; ++length) {
                for (const index of [0, 1, 2, -1, 0x40000000]) {
                    for (const all of [true, false]) {
                        const access = compiled(new Function(...source), make(64), 0, true);
                        const array = make(length);
                        const expectedArray = make(length);
                        const expected = new Function(...source)(expectedArray, index, all);
                        expect(access(array, index, all)).toEqual(expected);
                        expect(Array.from(array)).toEqual(Array.from(expectedArray));
                    }
                }
            }
        }
    }
});
