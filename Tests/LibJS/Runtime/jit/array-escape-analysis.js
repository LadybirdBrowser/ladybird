// JIT code never allocates array literals if code only reads their length and elements at constant indices. Exits
// create them, like the objects in escape-analysis.js.

const iterations = 100;
const collect = (...values) => values;

test("reads of elements and lengths", () => {
    function sum(a, b) {
        const pair = [a, b];
        return pair[0] + pair[1] + pair.length;
    }
    function empty() {
        return [].length;
    }
    function missing(a) {
        const pair = [a, a];
        return pair[2];
    }
    function indexed(a, i) {
        const pair = [a, a + 1];
        return pair[i];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(sum(i, 1)).toBe(i + 3);
        expect(empty()).toBe(0);
        expect(missing(i)).toBeUndefined();
        expect(indexed(i, i % 2)).toBe(i + (i % 2));
    }
    expect(sum("a", "b")).toBe("ab2");
    expect(sum(0.5, 1)).toBe(3.5);
    expect(indexed(1, 2)).toBeUndefined();
});

test("exits create the arrays, once each, with their elements", () => {
    function live(a, b, reveal) {
        const pair = [a, b];
        const alias = pair;
        const box = { pair };
        const nested = [pair, box, []];
        const sum = a + b;
        // NB: This call never runs before the function is compiled, so it is an exit, which needs the arrays.
        if (reveal) return reveal(pair, alias, box, nested, sum);
        return pair[0] + sum;
    }
    for (let i = 0; i < iterations; ++i) expect(live(i, 1, null)).toBe(2 * i + 1);
    for (const values of [
        [2, 3],
        ["x", {}],
        [1.5, null],
    ]) {
        const [pair, alias, box, nested] = live(...values, collect);
        expect(Array.isArray(pair)).toBeTrue();
        expect(Object.getPrototypeOf(pair)).toBe(Array.prototype);
        expect(pair.length).toBe(2);
        expect(pair[0]).toBe(values[0]);
        expect(pair[1]).toBe(values[1]);
        expect(alias).toBe(pair);
        expect(box.pair).toBe(pair);
        expect(nested[0]).toBe(pair);
        expect(nested[1]).toBe(box);
        expect(nested[2]).toEqual([]);
        pair.push(4);
        pair[0] = 5;
        expect(pair).toEqual([5, values[1], 4]);
    }
});

test("arrays and objects that refer to each other", () => {
    function cyclic(a, reveal) {
        const object = { a, list: null };
        const list = [object, a];
        object.list = list;
        if (reveal) return reveal(object, list);
        return object.a + list.length;
    }
    for (let i = 0; i < iterations; ++i) expect(cyclic(i, null)).toBe(i + 2);
    const [object, list] = cyclic(7, collect);
    expect(object.list).toBe(list);
    expect(list[0]).toBe(object);
    expect(list[1]).toBe(7);
});

test("arguments of inlined calls that leave early or exit", () => {
    function pick(names, early) {
        if (early) return names;
        return names.map(name => name + "!");
    }
    function caller(a, early) {
        const names = pick([a, "y"], early);
        return early ? 1 : names;
    }
    function add(a, b) {
        return a + b;
    }
    function applies(a, b) {
        return add.apply(null, [a, b]);
    }
    for (let i = 0; i < iterations; ++i) {
        expect(caller("x", true)).toBe(1);
        expect(applies(i, 1)).toBe(i + 1);
    }
    expect(caller("x", false)).toEqual(["x!", "y!"]);
    expect(applies("x", "y")).toBe("xy");
});

test("arrays made in loops and branches", () => {
    function last(n, reveal) {
        let result = 0;
        let pair = [0, 0];
        for (let i = 0; i < n; ++i) {
            const next = [i, i * 2];
            result += next[0] + next[1];
            if (i === reveal) return [next, pair];
        }
        return result;
    }
    function branch(a, flag) {
        const list = flag ? [a] : [a, a];
        return list.length;
    }
    for (let i = 0; i < iterations; ++i) {
        expect(last(4, -1)).toBe(18);
        expect(branch(i, i % 2 === 0)).toBe(i % 2 === 0 ? 1 : 2);
    }
    expect(last(4, 2)).toEqual([
        [2, 4],
        [0, 0],
    ]);
});

test("arrays that code writes to or passes on", () => {
    function grows(a) {
        const list = [a];
        list.push(a + 1);
        return list.length;
    }
    function writes(a) {
        const list = [a, a];
        list[0] = a + 1;
        list.length = 1;
        return list[0] + list.length;
    }
    function holds(a) {
        const list = [{ a }];
        return list[0].a;
    }
    for (let i = 0; i < iterations; ++i) {
        expect(grows(i)).toBe(2);
        expect(writes(i)).toBe(i + 2);
        expect(holds(i)).toBe(i);
    }
});

test("collections while arrays are virtual", () => {
    function churn(a, f) {
        const list = [{ a }, `${a}!`];
        f();
        return list;
    }
    function reads(a, f) {
        const list = [`${a}!`, a];
        f();
        return list[0] + list[1];
    }
    for (let i = 0; i < iterations; ++i) {
        expect(churn(i, () => {})[1]).toBe(`${i}!`);
        expect(reads(i, () => {})).toBe(`${i}!${i}`);
    }
    expect(churn(1, gc)).toEqual([{ a: 1 }, "1!"]);
    expect(reads(1, gc)).toBe("1!1");
});

test("arrays read through legacy arguments", () => {
    const failures = compareCompiledWithInterpreter(
        () => {
            function access(accessing) {
                // A debugger statement keeps this function from being inlined.
                debugger;
                if (!accessing) return 0;
                const seen = middle.arguments[0];
                seen.push(9);
                return [seen === middle.arguments[0], Array.isArray(seen), seen[0]];
            }
            function middle(list, accessing) {
                const seen = access(accessing);
                return [seen, list.length, list[1]];
            }
            return accessing => middle([1, 2], accessing);
        },
        { warmUp: () => [false], probes: { access: () => [true] } }
    );
    expect(failures).toEqual([]);
});

test("arrays read through legacy arguments by code of another realm", () => {
    const other = createRealm();
    const access = other.eval("(f => (f ? f.arguments[0] : 0))");
    function middle(list, accessing) {
        return access(accessing ? middle : null);
    }
    function outer(a, accessing) {
        return middle([a], accessing);
    }
    for (let i = 0; i < iterations; ++i) expect(outer(i, false)).toBe(0);
    const list = outer(1, true);
    expect(list).toEqual([1]);
    expect(Object.getPrototypeOf(list)).toBe(Array.prototype);
});
