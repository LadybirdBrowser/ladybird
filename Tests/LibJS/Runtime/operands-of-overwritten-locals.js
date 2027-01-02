test("operands keep their values while nested expressions overwrite locals", () => {
    function run(x, y, object) {
        return [x, (y + y++) * (x + (x = 10)), x + (object[y + (y = 5)] ??= x++ + y), (x, (x += y), x), y, (y = x) + y];
    }
    expect(run(1, 2, {})).toEqual([1, 44, 25, 16, 5, 32]);
});

test("operands of enclosing expressions survive a comma", () => {
    function run(x, y) {
        return x + ((x = 5), x + x++, (x ??= 1), x?.toFixed, y + (y = x)) + (x + y);
    }
    expect(run(1, 2)).toBe(1 + (2 + 6) + 12);
});

test("operands survive short-circuiting on either way", () => {
    function run(x, y, condition) {
        return [x, condition && (x = y), x, condition ? x + (x = 7) : (x = 8), x, (y ||= x), y];
    }
    expect(run(1, 2, true)).toEqual([1, 2, 2, 9, 7, 2, 2]);
    expect(run(1, 0, false)).toEqual([1, false, 1, 8, 8, 8, 8]);
});

test("operands survive optional calls whose arguments overwrite them", () => {
    function run(x, y) {
        return [x, x?.add(y, (x = null), y++), x?.add(y), y, y?.toString((y = undefined))];
    }
    const object = {
        add(...values) {
            return this === object ? values : "wrong receiver";
        },
    };
    expect(run(object, 1)).toEqual([object, [1, null, 1], undefined, 2, "2"]);
});

test("operands survive logical assignments whose values overwrite them", () => {
    function run(x, key) {
        const first = x;
        const result = [key, (x[key] ??= ((x = { b: 1 }), (key = "b"))), (x[key] &&= key + (key = "c")), key];
        return [result, first, x];
    }
    expect(run({}, "a")).toEqual([["a", "b", "bc", "c"], { a: "b" }, { b: "bc" }]);
});

test("operands survive defaults and computed keys of patterns", () => {
    function run(x, y) {
        return [x, ([x = y++, y] = [undefined, x + y]), x, y, ({ [y++]: x = y } = {}), x, y];
    }
    expect(run(1, 2)).toEqual([1, [undefined, 3], 2, 3, {}, 4, 4]);
});

asyncTest("operands survive suspension", async () => {
    function* generate(x) {
        return [x, x + (yield x) + x++, (x ??= yield), x + (yield (x = 5)), x];
    }
    const generator = generate(1);
    expect(generator.next().value).toBe(1);
    expect(generator.next(10).value).toBe(5);
    expect(generator.next(20).value).toEqual([1, 12, 2, 22, 5]);

    async function wait(x) {
        return [x, x + (await (x = 3)) + x++, x];
    }
    expect(await wait(1)).toEqual([1, 7, 4]);
});

test("a short-circuit expression can overwrite an arrow function parameter", () => {
    const run = (x, condition) => [x, condition && (x = 2), x];
    expect(run(1, true)).toEqual([1, 2, 2]);
    expect(run(1, false)).toEqual([1, false, 1]);
});
