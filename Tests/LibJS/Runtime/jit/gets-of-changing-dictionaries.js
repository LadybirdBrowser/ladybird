// JIT code finds the properties of dictionary objects by their shape at sites that see many shapes, like those of other
// objects. But a dictionary shape stays the same when the properties of its object change.

const OBJECT_COUNT = 12;
const sumOfIds = (OBJECT_COUNT * (OBJECT_COUNT - 1)) / 2;

function makePlain(id, prototype) {
    const object = Object.create(prototype);
    object["own" + id] = id;
    object.value = id;
    return object;
}

function makeDictionary(id, prototype) {
    const object = Object.create(prototype);
    object.doomed = -1;
    object.value = id;
    for (let i = 0; i < 300; ++i) object["filler" + i] = -1;
    return object;
}

// Expects the sum of a property of the objects at a named and at a keyed site, which are compiled for the first sum.
function makeExpectSum(name) {
    const sums = [`object.${name}`, "object[name]"].map(get => {
        const sum = new Function(
            "objects",
            "name",
            `let sum = 0; for (const object of objects) sum += ${get} ?? 0; return sum;`
        );
        jit.prepare(sum);
        return sum;
    });
    return (objects, expected) => {
        for (const sum of sums) {
            for (let i = 0; i < 20; ++i) expect(sum(objects, name)).toBe(expected);
            if (!jit.isCompiled(sum)) {
                const isCompiled = jit.compile(sum);
                if (!jit.forcesDiscards) expect(isCompiled).toBe(jit.enabled);
            }
            for (let i = 0; i < 20; ++i) expect(sum(objects, name)).toBe(expected);
        }
    };
}

test("properties that move, come and go", () => {
    const prototype = {};
    const objects = [];
    for (let i = 0; i < OBJECT_COUNT; ++i) objects.push((i % 2 ? makePlain : makeDictionary)(i, prototype));
    const expectSumOfValues = makeExpectSum("value");
    const expectSumOfLate = makeExpectSum("late");
    expectSumOfValues(objects, sumOfIds);
    expectSumOfLate(objects, 0);

    // Every property after the deleted one moves.
    for (const object of objects) delete object.doomed;
    expectSumOfValues(objects, sumOfIds);

    prototype.late = 1;
    expectSumOfLate(objects, OBJECT_COUNT);
    for (const object of objects) object.late = 2;
    expectSumOfLate(objects, 2 * OBJECT_COUNT);
    for (const object of objects) delete object.late;
    expectSumOfLate(objects, OBJECT_COUNT);
    delete prototype.late;
    expectSumOfLate(objects, 0);

    for (const object of objects) Object.defineProperty(object, "value", { get: () => 1 });
    expectSumOfValues(objects, OBJECT_COUNT);
});

test("the first change of an object that just became a dictionary", () => {
    // Objects with this many properties get another dictionary with another prototype. They are few, so that a site
    // remembers all of their shapes.
    const objects = [];
    for (let id = 0; id < 5; ++id) {
        const object = { doomed: -1, value: id };
        for (let i = 0; i < 66000; ++i) object["filler" + i] = -1;
        objects.push(Object.setPrototypeOf(object, null));
    }
    const expectSumOfValues = makeExpectSum("value");
    expectSumOfValues(objects, 10);
    for (const object of objects) delete object.doomed;
    expectSumOfValues(objects, 10);
});

test("dictionaries on the prototype chain", () => {
    const holder = makeDictionary(0, null);
    holder.inherited = 1;
    const objects = [];
    for (let i = 0; i < OBJECT_COUNT; ++i) objects.push(makePlain(i, holder));
    const expectSumOfInherited = makeExpectSum("inherited");
    expectSumOfInherited(objects, OBJECT_COUNT);
    delete holder.doomed;
    expectSumOfInherited(objects, OBJECT_COUNT);
    delete holder.inherited;
    expectSumOfInherited(objects, 0);
    holder.inherited = 2;
    expectSumOfInherited(objects, 2 * OBJECT_COUNT);
});
