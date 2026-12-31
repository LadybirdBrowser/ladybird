test("length is 1", () => {
    expect(Array.prototype.join).toHaveLength(1);
});

test("basic functionality", () => {
    expect(["hello", "friends"].join()).toBe("hello,friends");
    expect(["hello", "friends"].join(undefined)).toBe("hello,friends");
    expect(["hello", "friends"].join(" ")).toBe("hello friends");
    expect(["hello", "friends", "foo"].join("~", "#")).toBe("hello~friends~foo");
    expect([].join()).toBe("");
    expect([null].join()).toBe("");
    expect([undefined].join()).toBe("");
    expect([undefined, null, ""].join()).toBe(",,");
    expect([1, null, 2, undefined, 3].join()).toBe("1,,2,,3");
    expect(Array(3).join()).toBe(",,");
});

test("circular references", () => {
    const a = ["foo", [], [1, 2, []], ["bar"]];
    a[1] = a;
    a[2][2] = a;
    // [ "foo", <circular>, [ 1, 2, <circular> ], [ "bar" ] ]
    expect(a.join()).toBe("foo,,1,2,,bar");
});

describe("elements read while joining", () => {
    test("elements that change the array while it is joined", () => {
        const array = [1, 2, 3];
        const changer = {
            toString() {
                array.length = 1;
                return "changed";
            },
        };
        array[1] = changer;
        expect(array.join()).toBe("1,changed,");

        const growing = ["a"];
        growing.push({
            toString() {
                growing.push("late");
                return "b";
            },
        });
        expect(growing.join("-")).toBe("a-b");
    });

    test("holes, nullish values, numbers and strings", () => {
        const holey = [1, , 3];
        expect(holey.join()).toBe("1,,3");
        Array.prototype[1] = "inherited";
        try {
            expect(holey.join()).toBe("1,inherited,3");
        } finally {
            delete Array.prototype[1];
        }
        expect([null, undefined, 0, -1, 2147483647, 1.5, "s", true].join(" ")).toBe("  0 -1 2147483647 1.5 s true");
        expect(["a", "b"].join(["x", "y"])).toBe("ax,yb");
    });

    test("array-likes and arrays with getters", () => {
        expect(Array.prototype.join.call({ length: 2, 0: "a", 1: "b" })).toBe("a,b");
        const array = [1, 2];
        Object.defineProperty(array, 0, { get: () => "getter" });
        expect(array.join()).toBe("getter,2");
    });
});

test("objects whose conversion is not a string", () => {
    const object = {
        toString() {
            return 42;
        },
    };
    let calls = 0;
    const counted = {
        toString() {
            ++calls;
            return {};
        },
        valueOf() {
            return 7;
        },
    };
    expect([object, counted].join()).toBe("42,7");
    expect(calls).toBe(1);
    expect(() => [Symbol("s")].join()).toThrow(TypeError);
    expect([1n, true].join()).toBe("1,true");
});

test("an unused separator is still converted for empty and single-element joins", () => {
    let calls = 0;
    const separator = {
        toString() {
            ++calls;
            return "separator".repeat(8192);
        },
    };
    expect([].join(separator)).toBe("");
    expect(["element"].join(separator)).toBe("element");
    expect(calls).toBe(2);
});

test("plain objects among other elements", () => {
    class Tagged {
        get [Symbol.toStringTag]() {
            return "Tag";
        }
    }
    const join = array => array.join("-");
    const mixed = [{}, 1, null, { a: 1 }, "s"];
    // NB: The first conversion of an object of a shape is what later ones may take their string from.
    for (let i = 0; i < 3; ++i) {
        expect(join(mixed)).toBe("[object Object]-1--[object Object]-s");
        expect(join([{}, new Tagged(), {}])).toBe("[object Object]-[object Tag]-[object Object]");
        expect(join([{}, [1, 2], {}])).toBe("[object Object]-1,2-[object Object]");
    }

    let calls = 0;
    mixed[3].toString = () => `own ${++calls}`;
    expect(join(mixed)).toBe("[object Object]-1--own 1-s");
    expect(calls).toBe(1);

    const originalToString = Object.prototype.toString;
    try {
        Object.prototype.toString = () => "changed";
        expect(join([{}, 1, {}])).toBe("changed-1-changed");
    } finally {
        Object.prototype.toString = originalToString;
    }
    expect(join([{}, 1, {}])).toBe("[object Object]-1-[object Object]");
});

describe("objects with the default conversion", () => {
    test("among strings, numbers and nullish values", () => {
        const array = [{ a: 1 }, "s", { a: 2 }, 3, null, { b: 1 }, new Map(), () => 1];
        for (let i = 0; i < 3; ++i) {
            expect(array.join("-")).toBe("[object Object]-s-[object Object]-3--[object Object]-[object Map]-() => 1");
        }
    });

    test("conversions that change between joins", () => {
        class Item {}
        const array = [new Item(), new Item(), new Item()];
        const joined = () => array.join("|");
        for (let i = 0; i < 3; ++i) {
            expect(joined()).toBe("[object Object]|[object Object]|[object Object]");
        }
        array[1].toString = () => "own";
        expect(joined()).toBe("[object Object]|own|[object Object]");
        Item.prototype[Symbol.toStringTag] = "Item";
        expect(joined()).toBe("[object Item]|own|[object Item]");
        Item.prototype.toString = () => "item";
        expect(joined()).toBe("item|own|item");
        Item.prototype[Symbol.toPrimitive] = () => "primitive";
        expect(joined()).toBe("primitive|primitive|primitive");
    });

    test("a conversion that changes the ones after it", () => {
        class Item {}
        const array = [new Item(), new Item(), new Item()];
        expect(array.join()).toBe("[object Object],[object Object],[object Object]");
        array[1] = {
            toString() {
                Item.prototype.toString = () => "late";
                return "changer";
            },
        };
        expect(array.join()).toBe("[object Object],changer,late");
    });

    test("runs of objects that convert alike", () => {
        class Tagged {}
        Tagged.prototype[Symbol.toStringTag] = "Tägged Ω";
        for (const count of [1, 2, 3, 4, 5, 8, 9, 40]) {
            for (const separator of [",", "", " and ", "é", "Ω"]) {
                const array = [];
                const strings = [];
                const add = (create, string) => {
                    for (let i = 0; i < count; ++i) {
                        array.push(create());
                        strings.push(string);
                    }
                };
                add(() => ({}), "[object Object]");
                add(() => "text", "text");
                add(() => ({ a: 1 }), "[object Object]");
                add(() => null, "");
                add(() => new Tagged(), "[object Tägged Ω]");
                add(() => ({}), "[object Object]");

                let expected = strings[0];
                for (let i = 1; i < strings.length; ++i) expected += separator + strings[i];
                expect(array.join(separator)).toBe(expected);
            }
        }
    });

    test("objects of different classes without a prototype of their own", () => {
        const array = [{}, [], new Date(NaN), new Error("e"), {}].map(object =>
            Object.setPrototypeOf(object, Object.prototype)
        );
        for (let i = 0; i < 3; ++i) {
            expect(array.join()).toBe("[object Object],[object Array],[object Date],[object Error],[object Object]");
        }
    });
});

test("join emits separators for unallocated slots and empty arrays with a length", () => {
    const array = [1, , "a"];
    array.length = 100;
    expect(array.join("")).toBe("1a");
    expect(array.join("💚")).toBe("1💚💚a" + "💚".repeat(97));
    expect(new Array(100).join("ø")).toBe("ø".repeat(99));
    expect(new Array(100).toString()).toBe(",".repeat(99));
});

test("join observes holes exposed by converting the separator", () => {
    const array = [1, 2, 3];
    const separator = {
        toString() {
            delete array[1];
            Object.setPrototypeOf(array, { __proto__: Array.prototype, 1: "inherited" });
            return "😊";
        },
    };
    expect(array.join(separator)).toBe("1😊inherited😊3");
});

test("join handles signed integers, non-integers and one-unit separators", () => {
    const array = [-2147483648, -0, 0, 2147483647, 0.125, Infinity, NaN];
    expect(array.join("雪")).toBe("-2147483648雪0雪0雪2147483647雪0.125雪Infinity雪NaN");
    expect(array.join("\ud800")).toBe("-2147483648\ud8000\ud8000\ud8002147483647\ud8000.125\ud800Infinity\ud800NaN");
});
