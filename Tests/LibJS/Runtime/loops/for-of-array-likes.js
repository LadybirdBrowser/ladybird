// Objects that are not arrays, but whose @@iterator is %Array.prototype.values%, are iterated like arrays.
const values = Array.prototype.values;

function loggingArrayLike(log, elements) {
    return new Proxy(elements, {
        get(target, key) {
            if (key === Symbol.iterator) {
                log.push("iterator");
                return values;
            }
            log.push(String(key));
            return target[key];
        },
    });
}

function collect(iterable) {
    const result = [];
    for (const value of iterable) result.push(value);
    return result;
}

test("elements, holes and lengths of plain objects", () => {
    for (const [object, expected] of [
        [{ length: 3, 0: "a", 2: "c" }, ["a", undefined, "c"]],
        [{ length: "2", 0: "a", 1: "b", 2: "c" }, ["a", "b"]],
        [{ length: -1, 0: "a" }, []],
        [{ 0: "a" }, []],
        [Object.create({ length: 2, 1: "inherited" }), [undefined, "inherited"]],
    ]) {
        object[Symbol.iterator] = values;
        expect(collect(object)).toEqual(expected);
        expect([...object]).toEqual(expected);
        expect([0, ...object, 1]).toEqual([0, ...expected, 1]);
        const [first, ...rest] = object;
        expect(first).toBe(expected[0]);
        expect(rest).toEqual(expected.slice(1));
    }
});

test("reads the length before each element", () => {
    const expected = ["iterator", "length", "0", "length", "1", "length"];
    const log = [];
    expect(collect(loggingArrayLike(log, { length: 2, 0: "a", 1: "b" }))).toEqual(["a", "b"]);
    expect(log).toEqual(expected);
    log.length = 0;
    expect([...loggingArrayLike(log, { length: 2, 0: "a", 1: "b" })]).toEqual(["a", "b"]);
    expect(log).toEqual(expected);
});

test("sees changes made during the iteration", () => {
    const object = { length: 2, 0: 0, 1: 1, [Symbol.iterator]: values };
    const seen = [];
    for (const value of object) {
        seen.push(value);
        if (object.length < 5) object[object.length++] = value + 10;
    }
    expect(seen).toEqual([0, 1, 10, 11, 20]);

    const growing = {
        length: 1,
        get 0() {
            this.length = 2;
            this[1] = "added";
            return "first";
        },
        [Symbol.iterator]: values,
    };
    expect([...growing]).toEqual(["first", "added"]);
});

test("throws what getters throw", () => {
    const withoutLength = {
        get length() {
            throw new RangeError("length");
        },
        [Symbol.iterator]: values,
    };
    const withoutElement = {
        length: 2,
        0: "a",
        get 1() {
            throw new RangeError("element");
        },
        [Symbol.iterator]: values,
    };
    expect(() => collect(withoutLength)).toThrowWithMessage(RangeError, "length");
    expect(() => [...withoutLength]).toThrowWithMessage(RangeError, "length");
    expect(() => collect(withoutElement)).toThrowWithMessage(RangeError, "element");
    expect(() => [...withoutElement]).toThrowWithMessage(RangeError, "element");
});

test("calls a return method that appears during the iteration", () => {
    const ArrayIteratorPrototype = Object.getPrototypeOf([][Symbol.iterator]());
    const object = { length: 3, 0: "a", 1: "b", 2: "c", [Symbol.iterator]: values };
    let next;
    try {
        for (const value of object) {
            ArrayIteratorPrototype.return = function () {
                next = this.next();
                return {};
            };
            break;
        }
    } finally {
        delete ArrayIteratorPrototype.return;
    }
    expect(next).toEqual({ value: "b", done: false });
});

test("objects without an iterator method cannot be spread", () => {
    expect(() => [...{ length: 1, 0: "a" }]).toThrow(TypeError);
    expect(() => [...{ length: 1, [Symbol.iterator]: undefined }]).toThrow(TypeError);
});
