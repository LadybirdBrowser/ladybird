function range(count, start = 0) {
    return Array.from({ length: count }, (_, index) => start + index);
}

function list(count, element) {
    return range(count).map(element).join(", ");
}

const counts = [199, 200, 201, 202, 300];

describe("large array literals", () => {
    test("elements are evaluated once, from left to right", () => {
        for (const count of counts) {
            const make = new Function("value", `return [${list(count, () => "value++")}, value];`);
            expect(make(0)).toEqual(range(count + 1));
        }
    });

    test("primitive literals before and after another element", () => {
        for (const count of counts) {
            const primitives = list(count, index => (index % 2 ? "-1" : "null"));
            const expected = range(count).map(index => (index % 2 ? -1 : null));
            const make = new Function("value", `return [${primitives}, value, ${primitives}];`);
            expect(make("x")).toEqual([...expected, "x", ...expected]);
            expect(new Function(`return [${primitives}];`)()).toEqual(expected);
        }
    });

    test("holes", () => {
        for (const count of counts) {
            const array = new Function("value", `return [value, ${",".repeat(count)} value];`)(1);
            expect(array).toHaveLength(count + 2);
            expect(Object.keys(array)).toEqual(["0", String(count + 1)]);
        }
    });

    test("spreads", () => {
        for (const count of counts) {
            const values = list(count, () => "value++");
            const make = new Function("value", "iterable", `return [${values}, ...iterable, ${values}];`);
            expect(make(0, ["a", "b"])).toEqual([...range(count), "a", "b", ...range(count, count)]);
        }
    });

    test("nested literals", () => {
        const inner = `[${list(300, () => "value++")}]`;
        const make = new Function("value", `return [${list(201, () => "0")}, value, ${inner}, ${inner}];`);
        expect(make(5).slice(201)).toEqual([5, range(300, 5), range(300, 305)]);
    });

    test("elements that suspend a generator", () => {
        const generator = new Function(
            `return function* () { return [${list(300, index => `yield ${index}`)}]; };`
        )()();
        let result = generator.next();
        while (!result.done) result = generator.next(result.value);
        expect(result.value).toEqual(range(300));
    });

    test("a literal that turns out to be a pattern", () => {
        for (const count of counts) {
            const targets = list(count, index => (index % 3 ? `target[${index}]` : `target[${index}] = "default"`));
            const assign = new Function("target", "source", `[${targets}, ...target.rest] = source; return target;`);
            const source = range(count + 2);
            source[3] = undefined;
            const target = assign([], source);
            expect(target.rest).toEqual([count, count + 1]);
            expect(target.slice(0, 5)).toEqual([0, 1, 2, "default", 4]);
            expect(target).toHaveLength(count);

            const names = list(count, index => `p${index}`);
            expect(new Function(`return ([${names}]) => p${count - 1};`)()(range(count))).toBe(count - 1);
        }
    });

    test("an element that throws", () => {
        let evaluated = 0;
        const next = () => evaluated++;
        const fail = () => {
            throw new TypeError("element failed");
        };
        const make = new Function("next", "fail", `return [${list(250, () => "next()")}, fail(), next()];`);
        expect(() => make(next, fail)).toThrowWithMessage(TypeError, "element failed");
        expect(evaluated).toBe(250);
    });
});
