// Compiled for-in loops look at their receiver once, before the loop, and check in each iteration that it still has the
// keys the loop started with.

function keysOf(value) {
    let keys = "";
    for (const key in value) keys += key + ",";
    return keys;
}

function keysWhile(object, callback) {
    let keys = "";
    for (const key in object) {
        keys += key + ",";
        callback(object, key);
    }
    return keys;
}

function pairsOf(outer, inner) {
    let pairs = "";
    for (const a in outer) {
        for (const b in inner) pairs += a + b + ",";
    }
    return pairs;
}

function warmUp(callback) {
    for (let i = 0; i < 1000; ++i) callback();
}

test("receivers of all kinds", () => {
    class Derived {
        a = 1;
    }
    Derived.prototype.inherited = 1;
    const dictionary = {};
    for (let i = 0; i < 200; ++i) dictionary["key" + i] = i;
    for (let i = 2; i < 200; ++i) delete dictionary["key" + i];

    warmUp(() => {
        expect(keysOf({ a: 1, b: 2 })).toBe("a,b,");
        expect(keysOf(new Derived())).toBe("a,inherited,");
        expect(keysOf([1, 2])).toBe("0,1,");
        expect(keysOf([1, , 3])).toBe("0,2,");
        expect(keysOf(dictionary)).toBe("key0,key1,");
        expect(keysOf("ab")).toBe("0,1,");
        expect(keysOf(new Uint8Array(2))).toBe("0,1,");
        expect(keysOf(1)).toBe("");
        expect(keysOf(null)).toBe("");
        expect(keysOf(undefined)).toBe("");
        expect(keysOf({})).toBe("");
    });
});

test("the receiver changes in the loop", () => {
    warmUp(() => expect(keysWhile({ a: 1, b: 2, c: 3 }, () => {})).toBe("a,b,c,"));

    const deleteLast = (object, key) => {
        if (key === "a") delete object.c;
    };
    const addAnother = (object, key) => {
        if (key === "a") object.d = 4;
    };
    const popElement = (array, key) => {
        if (key === "0") array.pop();
    };
    for (let i = 0; i < 100; ++i) {
        expect(keysWhile({ a: 1, b: 2, c: 3 }, deleteLast)).toBe("a,b,");
        expect(keysWhile({ a: 1, b: 2, c: 3 }, addAnother)).toBe("a,b,c,");
        expect(keysWhile([1, 2, 3], popElement)).toBe("0,1,");
    }
});

test("the prototype changes in the loop", () => {
    const deleteInherited = (object, key) => {
        if (key === "a") delete Object.getPrototypeOf(object).inherited;
    };
    warmUp(() => {
        const object = { __proto__: { inherited: 1 }, a: 1, b: 2 };
        expect(keysWhile(object, () => {})).toBe("a,b,inherited,");
        expect(keysWhile(object, deleteInherited)).toBe("a,b,");
    });
});

test("the variable of the receiver changes in the loop", () => {
    function keysOfFirst(object) {
        let keys = "";
        for (const key in object) {
            keys += key + ",";
            object = 1;
        }
        return keys;
    }
    warmUp(() => expect(keysOfFirst({ a: 1, b: 2 })).toBe("a,b,"));
});

test("nested loops", () => {
    warmUp(() => {
        expect(pairsOf({ a: 1, b: 2 }, { c: 1, d: 2 })).toBe("ac,ad,bc,bd,");
        expect(pairsOf({ a: 1 }, null)).toBe("");
        expect(pairsOf([1], "ab")).toBe("00,01,");
    });
});

test("indexed properties come and go without a change of shape", () => {
    class Derived {
        a = 1;
    }
    Derived.prototype.inherited = 1;
    const expectKeys = (object, keys) => {
        for (let i = 0; i < 3; ++i) expect(keysOf(object)).toBe(keys);
    };
    warmUp(() => expect(keysOf(new Derived())).toBe("a,inherited,"));

    const object = new Derived();
    object[1] = 1;
    expectKeys(object, "1,a,inherited,");
    expectKeys(new Derived(), "a,inherited,");

    Derived.prototype[0] = 1;
    expectKeys(new Derived(), "a,0,inherited,");
    delete Derived.prototype[0];
    expectKeys(new Derived(), "a,inherited,");

    Object.prototype[5] = 1;
    try {
        expectKeys(new Derived(), "a,inherited,5,");
    } finally {
        delete Object.prototype[5];
    }
    expectKeys(new Derived(), "a,inherited,");
});
