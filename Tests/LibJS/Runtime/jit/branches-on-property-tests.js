// Tests of whether an object has a property whose answer a branch uses. Code that knows the answer goes straight to the
// target of the branch, and keys and objects it cannot answer for take the slow path.

const reserved = { key: true, ref: true };
const hasOwn = Object.prototype.hasOwnProperty;

function countUnreserved(props) {
    let copied = "";
    for (const name in props) {
        if (hasOwn.call(props, name) && !reserved.hasOwnProperty(name)) copied += name;
        else copied += "-";
    }
    return copied;
}

function classify(object, key) {
    if (hasOwn.call(object, key)) return "own";
    if (key in object) return "inherited";
    return "none";
}

function answers(object, key) {
    const own = hasOwn.call(object, key);
    const found = key in object;
    return own ? [own, found] : [found, own];
}

function countElements(array, length) {
    let count = 0;
    for (let i = 0; i < length; ++i) {
        if (i in array) ++count;
    }
    return count;
}

test("constant object asked for each key of another", () => {
    const props = { a: 1, key: 2, b: 3, ref: 4, c: 5 };
    const inherits = Object.create({ inherited: 1 }, { d: { value: 1, enumerable: true } });
    for (let i = 0; i < 2000; ++i) {
        expect(countUnreserved(props)).toBe("a-b-c");
        expect(countUnreserved(inherits)).toBe("d-");
    }
    reserved.c = true;
    expect(countUnreserved(props)).toBe("a-b--");
    delete reserved.key;
    expect(countUnreserved(props)).toBe("akeyb--");
});

test("own, inherited and absent keys", () => {
    const symbol = Symbol();
    const object = { __proto__: { inherited: 1 }, own: undefined, 3: 1, [symbol]: 1 };
    const cases = [
        ["own", "own"],
        ["inherited", "inherited"],
        ["toString", "inherited"],
        ["absent", "none"],
        [["o", "wn"].join(""), "own"],
        [3, "own"],
        ["3", "own"],
        [4, "none"],
        [symbol, "own"],
        [Symbol(), "none"],
    ];
    for (let i = 0; i < 1000; ++i) {
        for (const [key, expected] of cases) expect(classify(object, key)).toBe(expected);
    }
});

test("answers that are also used as values", () => {
    const object = { own: 1 };
    for (let i = 0; i < 2000; ++i) {
        expect(answers(object, "own")).toEqual([true, true]);
        expect(answers(object, "toString")).toEqual([true, false]);
        expect(answers(object, "absent")).toEqual([false, false]);
    }
});

test("elements and holes", () => {
    for (let i = 0; i < 2000; ++i) {
        expect(countElements([1, 2, 3], 5)).toBe(3);
        expect(countElements([1, , 3], 3)).toBe(2);
        expect(countElements(new Uint8Array(2), 4)).toBe(2);
    }
});

test("proxies", () => {
    let traps = 0;
    const proxy = new Proxy(
        {},
        {
            has(_, key) {
                ++traps;
                return key === "yes";
            },
        }
    );
    for (let i = 0; i < 1000; ++i) {
        expect(classify(proxy, "yes")).toBe("inherited");
        expect(classify(proxy, "no")).toBe("none");
    }
    expect(traps).toBe(2000);
});
