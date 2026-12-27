test("basic functionality", () => {
    let o = {
        var1: "foo",
        var2: 42,
        arr: [
            1,
            2,
            {
                nested: {
                    hello: "world",
                },
                get x() {
                    return 10;
                },
            },
        ],
        obj: {
            subarr: [3],
        },
    };

    let string = JSON.stringify(o, (key, value) => {
        if (key === "hello") return undefined;
        if (value === 10) return 20;
        if (key === "subarr") return [3, 4, 5];
        return value;
    });

    expect(string).toBe('{"var1":"foo","var2":42,"arr":[1,2,{"nested":{},"x":20}],"obj":{"subarr":[3,4,5]}}');

    string = JSON.stringify(o, ["var1", "var1", "var2", "obj"]);
    expect(string).toBe('{"var1":"foo","var2":42,"obj":{}}');

    string = JSON.stringify(o, ["var1", "var1", "var2", "obj", "subarr"]);
    expect(string).toBe('{"var1":"foo","var2":42,"obj":{"subarr":[3]}}');
});

test("toJSON and the replacer both receive string keys for large indices", () => {
    const calls = [];
    const item = {
        toJSON(key) {
            calls.push(["toJSON", key]);
            return "item";
        },
    };
    const object = { 999: item, 1000: item, 4294967294: item, 4294967295: item, é: item };
    JSON.stringify(object, (key, value) => {
        if (value === "item") calls.push(["replacer", key]);
        return value;
    });
    expect(calls).toEqual(
        Object.keys(object).flatMap(key => [
            ["toJSON", key],
            ["replacer", key],
        ])
    );
});

test("array replacers keep the first occurrence of each converted key", () => {
    for (const count of [0, 29, 30, 31, 128, 40000]) {
        const keys = Array.from({ length: count }, (_, i) => "k" + i);
        const replacer = [new String("z"), 1, ...keys, "1", new Number(1), "z", new String("a"), "a"];
        const object = { a: 2, 1: 1, z: 0, omitted: true };
        expect(JSON.stringify(object, replacer)).toBe('{"z":0,"1":1,"a":2}');
    }
});
