// The storage of an object's properties grows to fit those that objects of the same shape got before.

function addProperties(object, names, seed) {
    for (let i = 0; i < names.length; ++i) object[names[i]] = seed + i;
    return object;
}

function expectProperties(object, names, seed) {
    expect(Object.keys(object)).toEqual(names);
    for (let i = 0; i < names.length; ++i) expect(object[names[i]]).toBe(seed + i);
}

const names = [];
for (let i = 0; i < 40; ++i) names.push("property" + i);

const makers = {
    objects: () => ({}),
    functions: () => () => 1,
    arrays: () => [],
};

for (const [kind, make] of Object.entries(makers)) {
    test(kind + " that stop at any point of the chain", () => {
        expectProperties(addProperties(make(), names, 0), names, 0);
        for (let count = 0; count <= names.length; ++count) {
            const some = names.slice(0, count);
            expectProperties(addProperties(make(), some, count), some, count);
        }
    });

    test(kind + " that leave the chain", () => {
        for (let count = 0; count < names.length; ++count) {
            const other = [...names.slice(0, count), "other", "another"];
            expectProperties(addProperties(make(), other, count), other, count);
        }
    });

    test(kind + " that lose properties and get more", () => {
        for (let count = 1; count < names.length; ++count) {
            const object = addProperties(make(), names.slice(0, count), 5);
            delete object[names[count - 1]];
            addProperties(object, ["one", "two", "three"], 100);
            expect(Object.keys(object)).toEqual([...names.slice(0, count - 1), "one", "two", "three"]);
            expect(object.three).toBe(102);
        }
    });
}

test("named additions in a hot loop", () => {
    function make(i) {
        const f = () => i;
        f.a = i;
        f.b = i + 1;
        f.c = i + 2;
        if (i % 3 === 0) f.d = i + 3;
        if (i % 7 === 0) f.e = i + 4;
        return f;
    }
    let sum = 0;
    for (let i = 0; i < 5000; ++i) {
        const f = make(i);
        sum += f.a + f.b + f.c + (f.d ?? 0) + (f.e ?? 0) - 3 * f();
    }
    expect(sum).toBe(5975479);
});
