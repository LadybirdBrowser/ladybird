// hasOwnProperty() on objects that hot code knows, for the keys of for-in loops and for others, while the objects gain
// and lose properties, and for objects that have own properties their shapes do not have.

function makeCounter(table) {
    return new Function(
        "table",
        "return props => { let n = ''; for (const k in props) if (table.hasOwnProperty(k)) n += k + ','; return n; }"
    )(table);
}

const props = { key: 1, ref: 2, id: 3, length: 4, 1: 5 };

function warmUp(ownNames) {
    let names;
    for (let i = 0; i < 3000; ++i) names = ownNames(props);
    return names;
}

test("plain objects that change", () => {
    const table = { key: true, ref: true };
    const ownNames = makeCounter(table);
    expect(warmUp(ownNames)).toBe("key,ref,");
    table.id = true;
    expect(ownNames(props)).toBe("key,ref,id,");
    expect(warmUp(ownNames)).toBe("key,ref,id,");
    delete table.key;
    expect(ownNames(props)).toBe("ref,id,");
    table[1] = true;
    expect(ownNames(props)).toBe("1,ref,id,");
    expect(warmUp(ownNames)).toBe("1,ref,id,");
    Object.setPrototypeOf(table, { __proto__: Object.prototype, key: true });
    expect(ownNames(props)).toBe("1,ref,id,");
});

test("the enumerated object itself", () => {
    const ownNames = makeCounter(props);
    expect(warmUp(ownNames)).toBe("1,key,ref,id,length,");
    expect(ownNames({ __proto__: { ref: 1 }, other: 1 })).toBe("ref,");
});

test("objects with own properties that are not in their shapes", () => {
    expect(warmUp(makeCounter(["a", "b"]))).toBe("1,length,");
    expect(warmUp(makeCounter(new String("ab")))).toBe("1,length,");
    expect(warmUp(makeCounter(new Uint8Array(2)))).toBe("1,");
    expect(warmUp(makeCounter(function (a) {}))).toBe("length,");
    expect(
        warmUp(
            makeCounter(
                new Proxy(
                    {},
                    {
                        getOwnPropertyDescriptor: (_, key) =>
                            key === "id" ? { value: 1, configurable: true } : undefined,
                    }
                )
            )
        )
    ).toBe("id,");
});

test("constant property names follow changes to the shape and enumerability", () => {
    const object = {
        get x() {
            throw new Error("unexpected property read");
        },
    };
    const check = new Function(
        "o",
        "return Object.hasOwn(o, 'x') + 2 * o.hasOwnProperty('x') + 4 * o.propertyIsEnumerable('x');"
    );
    jit.prepare(check);
    for (let i = 0; i < 10; ++i) check(object);
    expect(jit.compile(check)).toBe(jit.enabled);
    expect(check(object)).toBe(7);
    object[0] = 42;
    expect(check(object)).toBe(7);
    Object.defineProperty(object, "x", { enumerable: false });
    expect(check(object)).toBe(3);
    delete object.x;
    expect(check(object)).toBe(0);
    expect(check(Object.create({ x: 1 }))).toBe(0);
});

test("an absent name can be present outside the shape", () => {
    const hasLength = new Function("o", "return Object.hasOwn(o, 'length');");
    jit.prepare(hasLength);
    for (let i = 0; i < 10; ++i) hasLength({});
    expect(jit.compile(hasLength)).toBe(jit.enabled);
    expect(hasLength({})).toBeFalse();
    expect(hasLength(Object.setPrototypeOf([], Object.prototype))).toBeTrue();
    expect(hasLength("")).toBeTrue();
    let calls = 0;
    const proxy = new Proxy(
        {},
        {
            getOwnPropertyDescriptor() {
                ++calls;
                return { configurable: true };
            },
        }
    );
    expect(hasLength(proxy)).toBeTrue();
    expect(calls).toBe(1);
});

test("a constant array index is independent of the shape", () => {
    const present = new Function("o", "return o.propertyIsEnumerable('0');");
    const object = {};
    jit.prepare(present);
    for (let i = 0; i < 10; ++i) present(object);
    expect(jit.compile(present)).toBe(jit.enabled);
    expect(present(object)).toBeFalse();
    object[0] = 42;
    expect(present(object)).toBeTrue();
    delete object[0];
    expect(present(object)).toBeFalse();
});

test("only canonical decimal strings name indices", () => {
    for (const key of ["7", "07", "+7", "-0", "7.0", "7\0", "7é", "9999999", "10000000"]) {
        const evaluate = new Function("o", "return Object.hasOwn(o, " + JSON.stringify(key) + ");");
        jit.prepare(evaluate);
        for (let i = 0; i < 10; ++i) evaluate([]);
        expect(jit.compile(evaluate)).toBe(jit.enabled);
        expect(evaluate({ 0: true, 7: true })).toBe(key === "7");
        expect(evaluate({ [key]: true })).toBeTrue();
        expect(evaluate(Object.create({ [key]: true }))).toBeFalse();
    }
});

test("property tests follow packed elements as they acquire holes", () => {
    function hasSecond(o) {
        return Object.hasOwn(o, 1) && o.propertyIsEnumerable("1");
    }
    jit.prepare(hasSecond);
    for (let i = 0; i < 10; ++i) hasSecond([1, 2]);
    expect(jit.compile(hasSecond)).toBe(jit.enabled);
    for (const finish of [x => x, Object.seal, Object.freeze]) {
        const keys = Object.keys({ a: 1, b: 2 });
        expect(hasSecond(keys)).toBeTrue();
        expect(hasSecond(finish([1, 2]))).toBeTrue();
        delete keys[1];
        expect(hasSecond(finish(keys))).toBeFalse();
        const array = [1];
        array.length = 100;
        expect(hasSecond(finish(array))).toBeFalse();
    }
});

test("typed array index checks follow resizing and detachment", () => {
    function query(view) {
        return Object.hasOwn(view, 2) + 2 * view.propertyIsEnumerable("2") + 4 * (2 in view);
    }
    const view = new BigInt64Array(3);
    jit.prepare(query);
    for (let i = 0; i < 10; ++i) query(view);
    expect(jit.compile(query)).toBe(jit.enabled);
    expect(query(view)).toBe(7);
    view.buffer.transfer();
    expect(query(view)).toBe(0);
    const buffer = new ArrayBuffer(4, { maxByteLength: 10 });
    const tracking = new Uint8Array(buffer);
    const fixed = new Uint8Array(buffer, 1, 3);
    Object.setPrototypeOf(fixed, { 2: 99 });
    expect(query(tracking)).toBe(7);
    expect(query(fixed)).toBe(7);
    buffer.resize(2);
    expect(query(tracking)).toBe(0);
    expect(query(fixed)).toBe(0);
    buffer.resize(6);
    expect(query(tracking)).toBe(7);
    expect(query(fixed)).toBe(7);
});
