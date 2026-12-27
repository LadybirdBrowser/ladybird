// JIT code that adds elements to arrays depends on Array.prototype and
// Object.prototype having no indexed properties. Here one of them gets its
// first one from a call in the middle of a loop that adds elements. Every case
// has a realm of its own, since a realm stops relying on this once it changed.

const source = `
    function pushElements(array, count, callback) {
        for (let i = 0; i < count; ++i) {
            callback(i);
            array.push(i);
        }
    }

    function storeElements(array, count, callback) {
        for (let i = 0; i < count; ++i) {
            callback(i);
            array[i] = i;
        }
    }

    function holeyArray() {
        const array = new Array(8);
        array[7] = "last";
        return array;
    }

    // The runs that warm the loop up define the setter too, on an object of
    // their own, so that the last run is in the same compiled code when it
    // defines it on the prototype.
    function run(addElements, createArray, prototype) {
        let calls;
        let array;
        let target;
        const callback = i => {
            if (i !== 3) return;
            Object.defineProperty(target, 4, {
                set(value) {
                    calls.push(this === array, value);
                },
            });
        };
        const addElementsWithSetterOn = object => {
            calls = [];
            array = createArray();
            target = object;
            addElements(array, 6, callback);
        };
        for (let i = 0; i < 200; ++i) addElementsWithSetterOn({});
        addElementsWithSetterOn(prototype);
        return [calls.join(), Object.hasOwn(array, 3), Object.hasOwn(array, 4), array[5]].join();
    }
`;

for (const prototype of ["Array.prototype", "Object.prototype"]) {
    for (const [addElements, createArray] of [
        ["pushElements", "() => []"],
        ["storeElements", "() => []"],
        ["storeElements", "holeyArray"],
    ]) {
        test(`${addElements} with ${createArray} and a setter on ${prototype}`, () => {
            const result = createRealm().eval(`${source}; run(${addElements}, ${createArray}, ${prototype})`);
            expect(result).toBe("true,4,true,false,5");
        });
    }
}
