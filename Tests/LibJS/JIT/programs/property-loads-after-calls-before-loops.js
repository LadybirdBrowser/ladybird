// A call before a loop can change the shape of an object that code checked before the call, and the loop reads the object
// again, while it stores elements of another one.

function sum(object, array, change) {
    let total = object.x;
    change(object);
    for (let i = 0; i < 8; ++i) {
        array[i & 3] = i;
        total += object.x;
    }
    return total;
}

const array = [0, 0, 0, 0];
const nothing = () => {};
const make = x => ({ a: 1, b: 2, c: 3, x });
for (let i = 0; i < 20000; ++i) sum(make(i), array, nothing);
console.log(sum(make(2), array, nothing));
console.log(
    sum(make(2), array, object => {
        delete object.x;
    })
);
console.log(
    sum(make(2), array, object => {
        delete object.a;
        object.x = 5;
    })
);
console.log(
    sum(make(2), array, object => {
        Object.defineProperty(object, "x", { get: () => 7 });
    })
);
