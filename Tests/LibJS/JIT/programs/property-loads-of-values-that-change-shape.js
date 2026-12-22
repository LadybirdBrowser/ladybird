// Loops check the shapes and the elements of values that stay the same in the loop, and move those checks and what they
// load out of it. Values that fail a check go through the interpreter, whatever other checks they passed.

const inner = { foo: 1337 };
const first = { y: inner, x: 1, pad: 1 };
const second = { y: inner, pad: 1, x: 1 };
first[0] = second[0] = 1;

function mixedAccesses(object) {
    let sum = 0;
    for (let i = 0; i < 30; ++i) sum = sum + object.x + object[0] + object.y.foo;
    return sum;
}
for (let i = 0; i < 20000; ++i) mixedAccesses(i % 2 ? first : second);
console.log(mixedAccesses(first), mixedAccesses(second));

function result(f, ...args) {
    try {
        return f(...args);
    } catch (e) {
        return e.constructor.name;
    }
}
console.log(result(mixedAccesses, [1]));
console.log(result(mixedAccesses, { 0: 2 }));
console.log(result(mixedAccesses, { 0: 2, y: { foo: 3 } }));

// The same for a value that the code knows as a constant, which is another object later.
let target = [99];
const packed = target;
function sumOfFirst(flag) {
    let sum = 0;
    for (let i = 0; i < 5; ++i) {
        if (flag === 1) sum += target[0];
    }
    return sum;
}
for (let i = 0; i < 50000; ++i) sumOfFirst(i % 2);
console.log(sumOfFirst(0), sumOfFirst(1));
packed.length = 0;
for (let i = 0; i < 50000; ++i) sumOfFirst(0);
target = { x: 1.5 };
for (let i = 0; i < 50000; ++i) sumOfFirst(0);
console.log(sumOfFirst(0), sumOfFirst(1));
