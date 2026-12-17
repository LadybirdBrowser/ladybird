test("Inline cache invalidated by deleting property from unique shape", () => {
    // Create an object with an unique shape by adding a huge amount of properties.
    let o = {};
    for (let x = 0; x < 1000; ++x) {
        o["prop" + x] = x;
    }

    function ic(o) {
        return o.prop2;
    }

    let first = ic(o);
    delete o.prop2;
    let second = ic(o);

    expect(first).toBe(2);
    expect(second).toBeUndefined();
});

function createObjectWithUniqueShape() {
    let o = {};
    for (let x = 0; x < 1000; ++x) {
        o["prop" + x] = x;
    }
    for (let x = 0; x < 1000; ++x) {
        delete o["prop" + x];
    }
    return o;
}

test("Getter that deletes itself from a unique shape", () => {
    let o = createObjectWithUniqueShape();
    Object.defineProperty(o, "accessor", {
        get() {
            delete o.accessor;
            return "getter";
        },
        configurable: true,
    });
    o.neighbor = "neighbor";

    function ic(o) {
        return o.accessor;
    }

    expect(ic(o)).toBe("getter");
    expect(ic(o)).toBeUndefined();
    expect(o.neighbor).toBe("neighbor");
});

test("Setter that deletes itself from a unique shape", () => {
    let o = createObjectWithUniqueShape();
    Object.defineProperty(o, "accessor", {
        set(value) {
            delete o.accessor;
        },
        configurable: true,
    });
    o.neighbor = "neighbor";

    function ic(o, value) {
        o.accessor = value;
    }

    ic(o, 1);
    ic(o, 2);
    expect(o.neighbor).toBe("neighbor");
    expect(o.accessor).toBe(2);
});

test("Global getter that deletes itself", () => {
    Object.defineProperty(globalThis, "selfDeletingGlobalGetter", {
        get() {
            delete globalThis.selfDeletingGlobalGetter;
            return "getter";
        },
        configurable: true,
    });
    globalThis.globalNeighbor = "neighbor";

    function ic() {
        return selfDeletingGlobalGetter;
    }

    expect(ic()).toBe("getter");
    expect(ic).toThrowWithMessage(ReferenceError, "'selfDeletingGlobalGetter' is not defined");
    expect(globalThis.globalNeighbor).toBe("neighbor");
});

test("Global setter that deletes itself", () => {
    Object.defineProperty(globalThis, "selfDeletingGlobalSetter", {
        set(value) {
            delete globalThis.selfDeletingGlobalSetter;
        },
        configurable: true,
    });
    globalThis.globalSetterNeighbor = "neighbor";

    function ic(value) {
        selfDeletingGlobalSetter = value;
    }

    ic(1);
    ic(2);
    expect(globalThis.globalSetterNeighbor).toBe("neighbor");
    expect(globalThis.selfDeletingGlobalSetter).toBe(2);
});

test("a cached property addition respects a new setter on the prototype", () => {
    const prototype = {};
    function make(value) {
        const object = Object.create(prototype);
        object.value = value;
        return object;
    }

    expect(make(1).value).toBe(1);
    expect(make(2).value).toBe(2);

    Object.defineProperty(prototype, "value", {
        set(value) {
            this.seen = value;
        },
    });
    const object = make(3);
    expect(Object.hasOwn(object, "value")).toBeFalse();
    expect(object.seen).toBe(3);
});

describe("Cached inherited setter", () => {
    function store(object, value) {
        object.x = value;
    }

    function setterChain() {
        const calls = [];
        const holder = {
            set x(value) {
                calls.push(value);
            },
        };
        const middle = Object.create(holder);
        const receiver = Object.create(middle);
        return { calls, middle, receiver };
    }

    test("is not called after a prototype in between gains the property", () => {
        const { calls, middle, receiver } = setterChain();
        store(receiver, 1);
        Object.defineProperty(middle, "x", { value: 0, writable: true, configurable: true });
        store(receiver, 2);
        expect(calls).toEqual([1]);
        expect(Object.hasOwn(receiver, "x")).toBeTrue();
        expect(receiver.x).toBe(2);
    });

    test("is not called after a prototype in between is unlinked", () => {
        const { calls, middle, receiver } = setterChain();
        store(receiver, 1);
        Object.setPrototypeOf(middle, null);
        store(receiver, 2);
        expect(calls).toEqual([1]);
        expect(receiver.x).toBe(2);
    });

    test("is not called after it unlinks a prototype in between", () => {
        const calls = [];
        const holder = {};
        const middle = Object.create(holder);
        Object.defineProperty(holder, "x", {
            set(value) {
                calls.push(value);
                Object.setPrototypeOf(middle, null);
            },
            configurable: true,
        });
        const receiver = Object.create(middle);
        store(receiver, 1);
        store(receiver, 2);
        expect(calls).toEqual([1]);
        expect(receiver.x).toBe(2);
    });

    test("is not called after it removes itself from its holder", () => {
        const calls = [];
        const holder = { a: 1 };
        Object.defineProperty(holder, "x", {
            set(value) {
                calls.push(value);
                delete holder.x;
                delete holder.a;
            },
            configurable: true,
        });
        const receiver = Object.create(Object.create(holder));
        store(receiver, 1);
        store(receiver, 2);
        expect(calls).toEqual([1]);
        expect(receiver.x).toBe(2);
    });
});

describe("Cached missing property", () => {
    function expectToBeFoundOnceAdded(read, receiver, holder) {
        expect(read(receiver)).toBeUndefined();
        expect(read(receiver)).toBeUndefined();
        holder.defaultProps = "added";
        try {
            expect(read(receiver)).toBe("added");
        } finally {
            delete holder.defaultProps;
        }
        expect(read(receiver)).toBeUndefined();
    }

    test("of a string is found once a prototype has it", () => {
        const read = value => value.defaultProps;
        expectToBeFoundOnceAdded(read, "path", String.prototype);
        expectToBeFoundOnceAdded(read, "path", Object.prototype);
    });

    test("of a String object is found once it or a prototype has it", () => {
        const read = value => value.defaultProps;
        const string = new String("path");
        expectToBeFoundOnceAdded(read, string, string);
        expectToBeFoundOnceAdded(read, string, String.prototype);
        expectToBeFoundOnceAdded(read, string, Object.prototype);
    });

    test("of an array is found once it or a prototype has it", () => {
        const read = value => value.defaultProps;
        const array = [1, 2];
        expectToBeFoundOnceAdded(read, array, array);
        expectToBeFoundOnceAdded(read, array, Array.prototype);
        expectToBeFoundOnceAdded(read, array, Object.prototype);
    });

    test("on two shapes is found once their prototype has it", () => {
        const prototype = {};
        const first = Object.create(prototype);
        const second = Object.create(prototype);
        second.other = true;

        function read(object) {
            return object.value;
        }

        expect(read(first)).toBeUndefined();
        expect(read(second)).toBeUndefined();
        expect(read(first)).toBeUndefined();
        expect(read(second)).toBeUndefined();

        prototype.value = 42;
        expect(read(first)).toBe(42);
        expect(read(second)).toBe(42);
    });
});
