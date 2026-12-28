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
