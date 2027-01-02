function sum() {
    let result = 0;
    for (let i = 0; i < arguments.length; ++i) result += arguments[i];
    return result;
}

function count() {
    return arguments.length;
}

// NB: Enough calls for the function that makes them to get compiled.
function repeat(callback) {
    for (let i = 0; i < 2000; ++i) callback(i);
}

test("a rest parameter that is only spread into a call", () => {
    const forward = (...rest) => sum(...rest);
    expect(forward()).toBe(0);
    expect(forward(1)).toBe(1);
    expect(forward(1, 2, 3)).toBe(6);
    repeat(i => expect(forward(i, 1, 2)).toBe(i + 3));
});

test("more arguments than a call keeps in place", () => {
    const forward = (...rest) => sum(...rest);
    const values = [];
    for (let i = 0; i < 100; ++i) values.push(i);
    expect(forward(...values)).toBe(4950);
    expect(forward.apply(null, values)).toBe(4950);
});

test("every number of arguments after the function ran often", () => {
    function sumAndCount() {
        return sum.apply(null, arguments) * 100 + arguments.length;
    }
    const forward = (...rest) => sumAndCount(...rest);
    const forwardAfterTwo = (a, b, ...rest) => sumAndCount(...rest);
    repeat(i => {
        expect(forward(i, 1)).toBe((i + 1) * 100 + 2);
        expect(forwardAfterTwo(0, 0, i, 1)).toBe((i + 1) * 100 + 2);
    });
    const values = [];
    for (let length = 0; length < 40; ++length) {
        const total = (length * (length + 1)) / 2;
        expect(forward(...values)).toBe(total * 100 + length);
        expect(forwardAfterTwo(-1, -2, ...values)).toBe(total * 100 + length);
        values.push(length + 1);
    }
    expect(forwardAfterTwo()).toBe(0);
    expect(forwardAfterTwo(1)).toBe(0);
    expect(forwardAfterTwo(1, 2)).toBe(0);
});

test("arguments before a spread of the rest parameter", () => {
    const receiver = {
        tag: "ok",
        collect(...values) {
            return [this.tag, ...values];
        },
    };
    const forward = (a, ...rest) => receiver.collect("first", a, ...rest);
    repeat(i => expect(forward(i, 2, 3)).toEqual(["ok", "first", i, 2, 3]));
    expect(forward()).toEqual(["ok", "first", undefined]);
    const values = [];
    for (let length = 0; length < 20; ++length) {
        expect(forward(1, ...values)).toEqual(["ok", "first", 1, ...values]);
        values.push(length);
    }

    const replace = (...rest) => receiver.collect(rest[0], (rest = [3]), ...rest);
    expect(replace(1, 2)).toEqual(["ok", 1, [3], 3]);
});

test("parameters before the rest parameter are not passed on", () => {
    const forward = (a, b, ...rest) => sum(...rest) * 1000 + a + b;
    expect(forward()).toBeNaN();
    expect(forward(1)).toBeNaN();
    expect(forward(1, 2)).toBe(3);
    expect(forward(1, 2, 3)).toBe(3003);
    expect(forward(1, 2, 3, 4)).toBe(7003);
    const counter = (a, b, ...rest) => count(...rest);
    expect(counter()).toBe(0);
    expect(counter(1)).toBe(0);
    expect(counter(1, 2)).toBe(0);
    expect(counter(1, 2, 3)).toBe(1);
    repeat(i => expect(forward(1, 2, i, 4)).toBe((i + 4) * 1000 + 3));
});

test("the this value of a method call", () => {
    const object = {
        base: 10,
        method(a, b) {
            return this.base + a + b;
        },
    };
    const forward = (...rest) => object.method(...rest);
    expect(forward(1, 2)).toBe(13);
    repeat(i => expect(forward(i, 2)).toBe(i + 12));
});

test("functions that are not ECMAScript functions", () => {
    const max = (...rest) => Math.max(...rest);
    expect(max(1, 5, 3)).toBe(5);
    const bound = sum.bind(null, 100);
    const forward = (...rest) => bound(...rest);
    expect(forward(1, 2)).toBe(103);
    repeat(i => expect(max(i, 5, 3)).toBe(Math.max(i, 5)));
});

test("a callee that is not a function", () => {
    const notAFunction = 1;
    const forward = (...rest) => notAFunction(...rest);
    expect(() => forward(1, 2)).toThrowWithMessage(TypeError, "is not a function");
});

test("an exception that the callee throws", () => {
    function thrower(value) {
        throw new RangeError("thrown " + value);
    }
    const forward = (...rest) => thrower(...rest);
    expect(() => forward(1)).toThrowWithMessage(RangeError, "thrown 1");
    const catching = (...rest) => {
        try {
            return thrower(...rest);
        } catch (error) {
            return error.message;
        }
    };
    expect(catching(2)).toBe("thrown 2");
});

test("the arguments object next to the rest parameter", () => {
    function forward(...rest) {
        return sum(...rest) + arguments.length * 1000 + arguments[0];
    }
    expect(forward(1, 2, 3)).toBe(3007);
    repeat(i => expect(forward(i, 2, 3)).toBe(3005 + 2 * i));
});

test("a rest parameter with other uses", () => {
    const withLength = (...rest) => sum(...rest) + rest.length;
    expect(withLength(1, 2, 3)).toBe(9);
    const twice = (...rest) => sum(...rest) + sum(...rest);
    expect(twice(1, 2, 3)).toBe(12);
    const inLoop = (...rest) => {
        let result = 0;
        for (let i = 0; i < 3; ++i) result += sum(...rest);
        return result;
    };
    expect(inLoop(1, 2, 3)).toBe(18);
    const written = (...rest) => {
        rest = [10, 20];
        return sum(...rest);
    };
    expect(written(1, 2, 3)).toBe(30);
    const changed = (...rest) => {
        rest.push(100);
        return sum(...rest);
    };
    expect(changed(1, 2, 3)).toBe(106);
    const captured = (...rest) => (() => sum(...rest))();
    expect(captured(1, 2, 3)).toBe(6);
    const withMore = (...rest) => sum(rest.length, ...rest);
    expect(withMore(1, 2, 3)).toBe(9);
    const returned = (...rest) => [sum(...rest), rest];
    expect(returned(1, 2)).toEqual([3, [1, 2]]);
    const unreachable = (...rest) => {
        return rest;
        sum(...rest);
    };
    expect(unreachable(1, 2)).toEqual([1, 2]);
    repeat(i => {
        expect(withLength(i, 2, 3)).toBe(i + 8);
        expect(twice(i, 2, 3)).toBe(2 * i + 10);
        expect(inLoop(i, 2, 3)).toBe(3 * i + 15);
        expect(changed(i, 2, 3)).toBe(i + 105);
    });
});

test("a rest parameter in a slot that an operand cannot reach", () => {
    // NB: Enough locals push the slot of the rest parameter out of reach of a narrow operand.
    const names = [];
    for (let i = 0; i < 300; ++i) names.push("l" + i);
    const forward = new Function(
        "sum",
        "...rest",
        `${names.map((name, i) => `let ${name} = ${i};`).join("\n")}
        return sum(...rest) + ${names.join(" + ")};`
    ).bind(null, sum);
    expect(forward(1, 2, 3)).toBe(6 + 44850);
    repeat(i => expect(forward(i, 1, 2)).toBe(i + 3 + 44850));
});

test("a rest parameter in the code of the parameters", () => {
    const forward = (a = () => sum(...rest), ...rest) => a();
    expect(forward(undefined, 1, 2)).toBe(3);
});

test("generators and async functions", () => {
    function* generator(...rest) {
        yield 1;
        yield sum(...rest);
    }
    const iterator = generator(1, 2, 3);
    expect(iterator.next().value).toBe(1);
    expect(iterator.next().value).toBe(6);

    let result = null;
    const asyncForward = async (...rest) => {
        await null;
        return sum(...rest);
    };
    asyncForward(1, 2, 3).then(value => {
        result = value;
    });
    runQueuedPromiseJobs();
    expect(result).toBe(6);
});

test("an optional call", () => {
    const forward = (...rest) => sum?.(...rest);
    expect(forward(1, 2, 3)).toBe(6);
    const missing = undefined;
    const forwardToNothing = (...rest) => missing?.(...rest);
    expect(forwardToNothing(1, 2, 3)).toBeUndefined();
});

test("a construct", () => {
    class Point {
        constructor(x, y) {
            this.x = x;
            this.y = y;
        }
    }
    const make = (...rest) => new Point(...rest);
    expect(make(1, 2).y).toBe(2);
});

// NB: These change the iteration of all arrays of the realm, and nothing can change it back for the fast paths, so
//     they come last.
test("an iterator method of arrays that something replaced", () => {
    const forward = (...rest) => sum(...rest);
    repeat(i => expect(forward(i, 1, 2)).toBe(i + 3));

    const withPrefix = (a, ...rest) => sum(10, a, ...rest);
    repeat(i => expect(withPrefix(i, 1, 2)).toBe(i + 13));

    const originalIterator = Array.prototype[Symbol.iterator];
    const seen = [];
    Array.prototype[Symbol.iterator] = function () {
        seen.push(this);
        this.push(1000);
        return originalIterator.call(this);
    };
    try {
        expect(forward(1, 2, 3)).toBe(1006);
        expect(seen).toHaveLength(1);
        expect(Array.isArray(seen[0])).toBeTrue();
        expect(seen[0]).toHaveLength(4);

        expect(withPrefix(1, 2, 3)).toBe(1016);
        expect(seen).toHaveLength(2);
        expect(seen[1]).toHaveLength(3);
        expect(seen[1][0]).toBe(2);

        const withLeading = (a, ...rest) => count(...rest);
        expect(withLeading(1, 2, 3)).toBe(3);
        expect(withLeading()).toBe(1);
    } finally {
        Array.prototype[Symbol.iterator] = originalIterator;
    }
    expect(forward(1, 2, 3)).toBe(6);
});

test("a next method of array iterators that something replaced", () => {
    const forward = (...rest) => sum(...rest);
    repeat(i => expect(forward(i, 1, 2)).toBe(i + 3));

    const arrayIteratorPrototype = Object.getPrototypeOf([][Symbol.iterator]());
    const originalNext = arrayIteratorPrototype.next;
    let calls = 0;
    arrayIteratorPrototype.next = function () {
        ++calls;
        const result = originalNext.call(this);
        if (!result.done) result.value *= 2;
        return result;
    };
    try {
        expect(forward(1, 2, 3)).toBe(12);
        expect(calls).toBe(4);
    } finally {
        arrayIteratorPrototype.next = originalNext;
    }
    expect(forward(1, 2, 3)).toBe(6);
});
