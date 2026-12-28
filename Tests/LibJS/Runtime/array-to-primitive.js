// ToPrimitive of an array with the builtin conversion methods joins its elements. Each conversion runs a few times,
// since the engine remembers the methods after the first one.

function convert(value) {
    return ["" + value, `${value}`, String(value), value + "", { [value]: 1 }];
}

function expectConversions(value, expected) {
    for (let i = 0; i < 5; ++i) {
        const [added, template, string, addedTo, object] = convert(value);
        expect(added).toBe(expected);
        expect(template).toBe(expected);
        expect(string).toBe(expected);
        expect(addedTo).toBe(expected);
        expect(Object.keys(object)[0]).toBe(expected);
    }
}

function restoring(object, key, callback) {
    const descriptor = Object.getOwnPropertyDescriptor(object, key);
    try {
        callback();
    } finally {
        if (descriptor) Object.defineProperty(object, key, descriptor);
        else delete object[key];
    }
}

test("arrays convert to the join of their elements", () => {
    expectConversions([], "");
    expectConversions([1], "1");
    expectConversions([1, "two", null, undefined, true, 0.5], "1,two,,,true,0.5");
    expectConversions([{}, {}, { a: 1 }, new Map()], "[object Object],[object Object],[object Object],[object Map]");
    expectConversions([1, , 3], "1,,3");
    expectConversions([1, [2, [3]]], "1,2,3");
    expect(+[7]).toBe(7);
    expect([7] * [6]).toBe(42);
    expect([2] > [10]).toBeTrue();
    expect([1] == 1).toBeTrue();
});

test("an array in itself converts to the empty string", () => {
    const array = [1];
    array.push(array, 2);
    expectConversions(array, "1,,2");
});

test("elements that run code run it once per conversion", () => {
    let calls = 0;
    const element = {
        toString() {
            ++calls;
            return "e";
        },
    };
    expectConversions([1, element, 2], "1,e,2");
    expect(calls).toBe(25);
});

test("a replaced method of the prototype is called", () => {
    const array = [1, 2];
    expectConversions(array, "1,2");
    restoring(Array.prototype, "join", () => {
        Array.prototype.join = () => "joined";
        expectConversions(array, "joined");
        Array.prototype.join = 1;
        expectConversions(array, "[object Array]");
    });
    expectConversions(array, "1,2");
    restoring(Array.prototype, "toString", () => {
        Array.prototype.toString = () => "string";
        expectConversions(array, "string");
    });
    expectConversions(array, "1,2");
    restoring(Array.prototype, "valueOf", () => {
        Array.prototype.valueOf = () => "value";
        expect("" + array).toBe("value");
        expect(`${array}`).toBe("1,2");
    });
    expectConversions(array, "1,2");
    restoring(Array.prototype, Symbol.toPrimitive, () => {
        Array.prototype[Symbol.toPrimitive] = hint => hint;
        expect("" + array).toBe("default");
        expect(`${array}`).toBe("string");
        expect(+[1]).toBeNaN();
    });
    expectConversions(array, "1,2");
});

test("a getter for join runs each time", () => {
    const array = [1, 2];
    const join = Array.prototype.join;
    let calls = 0;
    restoring(Array.prototype, "join", () => {
        Object.defineProperty(Array.prototype, "join", {
            get() {
                ++calls;
                return join;
            },
            configurable: true,
        });
        expectConversions(array, "1,2");
    });
    expect(calls).toBe(25);
});

test("own methods and subclasses with methods", () => {
    const own = [1, 2];
    expectConversions(own, "1,2");
    own.join = () => "own";
    expectConversions(own, "own");

    class Sub extends Array {}
    expectConversions(Sub.of(1, 2), "1,2");
    class Named extends Array {
        join() {
            return "named";
        }
    }
    expectConversions(Named.of(1, 2), "named");

    const bare = [1, 2];
    Object.setPrototypeOf(bare, null);
    expect(() => "" + bare).toThrow(TypeError);
});

test("runs of objects that stop being alike", () => {
    class Tagged {
        get [Symbol.toStringTag]() {
            return "Tagged";
        }
    }
    const plain = "[object Object]";
    expectConversions([{ a: 1 }, { a: 2 }, { b: 1 }, 5, { a: 3 }], [plain, plain, plain, 5, plain].join());
    expectConversions([{ a: 1 }, { a: 2 }, new Tagged(), { a: 3 }], [plain, plain, "[object Tagged]", plain].join());
    expectConversions([[], {}, [], {}], `,${plain},,${plain}`);
});
