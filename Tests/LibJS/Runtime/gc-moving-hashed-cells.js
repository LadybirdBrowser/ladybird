// Objects that were hashed are still found after collections move them, also as others among them die and new objects take
// the freed slots, get hashed and move in turn.

const COUNT = 2000;
const map = new Map();
const weakMap = new WeakMap();

function addObjects() {
    for (let id = 0; id < COUNT; ++id) {
        const object = { id };
        map.set(object, id);
        weakMap.set(object, id);
    }
}

function countFoundObjects() {
    let found = 0;
    for (const [object, id] of map) {
        if (object.id === id && map.get(object) === id && weakMap.get(object) === id) ++found;
    }
    return found;
}

addObjects();

runAfterMovingCollection(() => {
    test("hashed objects are found after they move", () => {
        expect(map.size).toBe(COUNT);
        expect(countFoundObjects()).toBe(COUNT);
    });

    // Three of four objects that moved die, among neighbors that live on.
    for (const object of [...map.keys()]) {
        if (object.id % 4 !== 0) map.delete(object);
    }

    runAfterMovingCollection(() => {
        test("the objects that live on are found after others died", () => {
            expect(map.size).toBe(COUNT / 4);
            expect(countFoundObjects()).toBe(COUNT / 4);
        });

        // New objects can take the slots of the dead ones, and get hashed and move as well.
        addObjects();

        runAfterMovingCollection(() => {
            test("new objects are found next to the old ones", () => {
                expect(map.size).toBe(COUNT / 4 + COUNT);
                expect(countFoundObjects()).toBe(COUNT / 4 + COUNT);
            });
        });
    });
});
