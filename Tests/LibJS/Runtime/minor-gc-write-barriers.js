// Each test makes a cell old with gc(), stores a new cell that nothing else refers to into it, and expects the new cell
// to survive a minor collection.

function churn() {
    const garbage = [];
    for (let i = 0; i < 2000; ++i) garbage.push({ garbage: i, text: "garbage" + i });
    return garbage.length;
}

function collectYoung() {
    gcYoung();
    churn();
    gcYoung();
}

test("classes whose fields all record their stores", () => {
    expect(classesThatMissStores()).toBe("");
});

test("which types record their stores", () => {
    expect(typesWithWrongEdgeStores()).toBe("");
});

test("jobs appended while draining an old promise queue", () => {
    const results = [];
    Promise.resolve().then(() => {
        for (let i = 0; i < 64; ++i) {
            Promise.resolve({ i }).then(value => results.push(value.i));
        }
        collectYoung();
    });
    gc();
    runQueuedPromiseJobs();
    expect(results).toEqual(Array.from({ length: 64 }, (_, i) => i));
});

test("the result and the reactions of an old promise", () => {
    let resolve;
    const promise = new Promise(r => (resolve = r));
    let results = [];
    gc();
    for (let i = 0; i < 3; ++i) promise.then(value => results.push(value.answer + i));
    collectYoung();
    resolve({ answer: 42 });
    collectYoung();
    runQueuedPromiseJobs();
    expect(results).toEqual([42, 43, 44]);
});

test("the values and the resolve functions of old promise combinators", () => {
    const resolvers = [];
    const promises = [0, 1, 2, 3].map(i => new Promise(resolve => (resolvers[i] = resolve)));
    let all, settled;
    Promise.all(promises).then(values => (all = values));
    Promise.allSettled(promises).then(values => (settled = values));
    runQueuedPromiseJobs();
    gc();
    for (let i = 0; i < 4; ++i) {
        resolvers[i]({ i });
        runQueuedPromiseJobs();
        collectYoung();
    }
    expect(all.map(value => value.i)).toEqual([0, 1, 2, 3]);
    expect(settled.map(entry => entry.value.i)).toEqual([0, 1, 2, 3]);
});

test("functions with a home object, class fields and private names", () => {
    function makeClass(i) {
        const key = "key" + i;
        return class extends Array {
            #secret = { i };
            [key] = { i: i + 1 };
            static #hidden = { i: i + 2 };
            static hidden() {
                return this.#hidden.i;
            }
            #method() {
                return this.#secret.i;
            }
            secret() {
                return this.#method() + super.push(1);
            }
        };
    }
    makeClass(0);
    gc();
    const classes = [];
    for (let i = 0; i < 8; ++i) {
        classes.push(makeClass(i));
        collectYoung();
    }
    gc();
    for (let i = 0; i < 8; ++i) {
        const instance = new classes[i]();
        classes[i].prototype.extra = { i };
        collectYoung();
        expect(instance.secret()).toBe(i + 1);
        expect(instance["key" + i].i).toBe(i + 1);
        expect(classes[i].hidden()).toBe(i + 2);
        expect(classes[i].prototype.extra.i).toBe(i);
    }
});

test("functions that compile for the first time once they are old", () => {
    const functions = [];
    for (let i = 0; i < 8; ++i)
        functions.push(new Function("x", `const f = y => ({ sum: x + y + ${i} }); return () => f(1);`));
    gc();
    const inner = functions.map((f, i) => {
        const result = f(i);
        collectYoung();
        return result;
    });
    gc();
    inner.forEach((f, i) => {
        expect(f().sum).toBe(2 * i + 1);
        collectYoung();
        expect(f().sum).toBe(2 * i + 1);
    });
});

test("template objects and for-in caches of old functions", () => {
    const tag = strings => strings;
    const site = () => tag`a${1}b${2}c`;
    const keysOf = object => {
        const keys = [];
        for (const key in object) keys.push(key);
        return keys;
    };
    gc();
    site();
    collectYoung();
    expect(site().raw).toEqual(["a", "b", "c"]);
    expect(site()).toBe(site());

    for (let i = 0; i < 4; ++i) {
        const object = {};
        const expected = [];
        for (let j = 0; j < 40; ++j) {
            object[`key${i}with${j}`] = j;
            expected.push(`key${i}with${j}`);
        }
        keysOf(object);
        collectYoung();
        expect(keysOf(object)).toEqual(expected);
    }
});

test("for-in caches of old functions whose object died", () => {
    const makeObject = i => {
        const object = {};
        for (let j = 0; j < 40; ++j) object[`dead${i}with${j}`] = j;
        return object;
    };
    for (let i = 0; i < 4; ++i) {
        const keysOf = new Function(
            "object",
            "const keys = []; for (const key in object) keys.push(key); return keys;"
        );
        keysOf(makeObject(`old${i}`));
        gc();
        // Only the cache of the loop holds the keys of this object once the object and its shape are gone.
        keysOf(makeObject(`new${i}`));
        collectYoung();
        const object = makeObject(`last${i}`);
        expect(keysOf(object)).toEqual(Object.keys(object));
    }
});

test("old arguments objects whose indices stop being mapped", () => {
    function f(a, b) {
        return [arguments, () => a, value => (a = value)];
    }
    const [mapped, getA, setA] = f({ i: 1 }, { i: 2 });
    gc();
    setA({ i: 3 });
    collectYoung();
    expect(mapped[0].i).toBe(3);
    delete mapped[0];
    mapped[0] = { i: 4 };
    collectYoung();
    expect(mapped[0].i).toBe(4);
    expect(getA().i).toBe(3);
    expect(mapped[1].i).toBe(2);
});

test("properties of old functions, proxies, wrappers and other exotic objects", () => {
    const owners = [
        function () {}.bind({}, {}),
        Math.max,
        new Proxy({}, {}),
        new String("string"),
        new Number(1),
        new Date(0),
        /regexp/g,
        new Error("error"),
        new AggregateError([]),
        new ArrayBuffer(8),
        new Uint8Array(8),
        new DataView(new ArrayBuffer(8)),
        [][Symbol.iterator](),
        new Map().entries(),
        new Set().values(),
        "a"[Symbol.iterator](),
        Promise.resolve(),
        Object(Symbol("symbol")),
        Object(1n),
        Array.prototype,
        new WeakMap(),
        (function* () {})(),
        new Intl.NumberFormat("en"),
    ];
    gc();
    owners.forEach((owner, i) => {
        for (let j = 0; j < 12; ++j) owner["minorCollectionTest" + j] = { sum: i + j };
        collectYoung();
        for (let j = 0; j < 12; ++j) {
            expect(owner["minorCollectionTest" + j].sum).toBe(i + j);
            delete owner["minorCollectionTest" + j];
        }
    });
});

test("the prototype of an old object", () => {
    const owner = {};
    const bound = function () {}.bind();
    gc();
    Object.setPrototypeOf(owner, { inherited: { i: 1 } });
    Object.setPrototypeOf(bound, { inherited: { i: 2 } });
    collectYoung();
    expect(owner.inherited.i).toBe(1);
    expect(bound.inherited.i).toBe(2);
});

test("the stack of an old error", () => {
    const error = new Error("the message");
    gc();
    // Only the error may keep the string that it caches alive, so this compares what is in it.
    const hashOfStack = () => {
        let hash = 0;
        for (const character of error.stack) hash = (hash * 31 + character.codePointAt(0)) | 0;
        return hash;
    };
    const hash = hashOfStack();
    collectYoung();
    expect(hashOfStack()).toBe(hash);
});

test("legacy static properties of RegExp", () => {
    gc();
    for (let i = 0; i < 4; ++i) {
        /(b+)(c+)/.exec("aaa" + i + "bb".repeat(i + 1) + "ccc" + i);
        collectYoung();
        expect(RegExp.$1).toBe("bb".repeat(i + 1));
        collectYoung();
        expect(RegExp.$1 + RegExp.$2).toBe("bb".repeat(i + 1) + "ccc");
        expect(RegExp.leftContext).toBe("aaa" + i);
        expect(RegExp.rightContext).toBe("" + i);
    }
});

test("old iterator helpers", () => {
    const flat = [1, 2, 3].values().flatMap(i => [{ i }, { i: i * 10 }]);
    const zipped = Iterator.concat([{ i: 1 }], [{ i: 2 }], [{ i: 3 }]);
    gc();
    const values = [];
    for (let i = 0; i < 6; ++i) {
        values.push(flat.next().value.i);
        collectYoung();
    }
    expect(values).toEqual([1, 10, 2, 20, 3, 30]);
    for (let i = 1; i < 4; ++i) {
        expect(zipped.next().value.i).toBe(i);
        collectYoung();
    }
});

test("resources of an old disposable stack", () => {
    const disposed = [];
    const stack = new DisposableStack();
    gc();
    for (let i = 0; i < 4; ++i) {
        stack.defer(() => disposed.push(i));
        stack.use({ [Symbol.dispose]: () => disposed.push(i * 10) });
        collectYoung();
    }
    stack.dispose();
    expect(disposed).toEqual([30, 3, 20, 2, 10, 1, 0, 0]);
});

test("resizing old buffers keeps their views and their memory in step", () => {
    const buffer = new ArrayBuffer(16, { maxByteLength: 1 << 20 });
    const view = new Uint8Array(buffer);
    gc();
    for (let size = 1024; size <= 1 << 20; size *= 4) {
        buffer.resize(size);
        view[size - 1] = 7;
        collectYoung();
        expect(view.length).toBe(size);
        expect(view[size - 1]).toBe(7);
    }
});

test("functions of old Intl objects", () => {
    const format = new Intl.NumberFormat("en");
    const collator = new Intl.Collator("en");
    const dates = new Intl.DateTimeFormat("en", { timeZone: "UTC" });
    gc();
    format.format;
    collator.compare;
    dates.format;
    collectYoung();
    expect(format.format(1234)).toBe("1,234");
    expect(["b", "a"].sort(collator.compare)).toEqual(["a", "b"]);
    expect(dates.format(0)).toBe("1/1/1970");
});
