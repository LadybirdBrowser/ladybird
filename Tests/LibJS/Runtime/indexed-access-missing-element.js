// NB: The reads run many times so that every tier of the engine sees the element that is missing.
function read(object, index) {
    return object[index];
}

function readManyTimes(object, index) {
    let result;
    for (let i = 0; i < 2000; ++i) result = read(object, index);
    return result;
}

describe("reads of elements that an object lacks", () => {
    test("past the end of an array", () => {
        const array = [1, 2];
        expect(readManyTimes(array, 5)).toBeUndefined();
        expect(readManyTimes(array, 1)).toBe(2);
    });

    test("hole of an array", () => {
        const array = [1, , 3];
        expect(readManyTimes(array, 1)).toBeUndefined();
    });

    test("element that appears on Array.prototype", () => {
        const array = [1, 2];
        expect(readManyTimes(array, 7)).toBeUndefined();
        Array.prototype[7] = "from Array.prototype";
        expect(readManyTimes(array, 7)).toBe("from Array.prototype");
        delete Array.prototype[7];
        expect(readManyTimes(array, 7)).toBeUndefined();
    });

    test("element that appears on Object.prototype", () => {
        const array = [1, 2];
        expect(readManyTimes(array, 8)).toBeUndefined();
        Object.prototype[8] = "from Object.prototype";
        expect(readManyTimes(array, 8)).toBe("from Object.prototype");
        expect(readManyTimes({ 0: "own" }, 8)).toBe("from Object.prototype");
        delete Object.prototype[8];
        expect(readManyTimes(array, 8)).toBeUndefined();
    });

    test("array with another prototype", () => {
        const array = [1, 2];
        Object.setPrototypeOf(array, { 5: "from the prototype" });
        expect(readManyTimes(array, 5)).toBe("from the prototype");
    });

    test("accessor on the prototype of an object with elements", () => {
        const prototype = {};
        Object.defineProperty(prototype, 3, {
            get() {
                return "from a getter";
            },
        });
        const object = Object.create(prototype);
        object[0] = "own";
        expect(readManyTimes(object, 0)).toBe("own");
        expect(readManyTimes(object, 3)).toBe("from a getter");
    });

    test("array that is the target of a proxy", () => {
        const target = [1, 2];
        const proxy = new Proxy(target, {
            get(target, key) {
                return key === "5" ? "from the proxy" : target[key];
            },
        });
        expect(readManyTimes(proxy, 5)).toBe("from the proxy");
        expect(readManyTimes(target, 5)).toBeUndefined();
    });
});
