// Compiled code that calls Promise.prototype.then, catch and finally through runtime helpers must call a replaced
// Promise[Symbol.species] getter, as the interpreter does. Replacing the getter stops the realm from taking the fast
// paths that skip it, so this program replaces it in a realm of its own, after a warm-up that took them.

const log = message => console.log(message);
const name = value => (value instanceof Promise ? Object.getPrototypeOf(value).constructor.name : typeof value);

function thenOf(promise, onFulfilled) {
    return promise.then(onFulfilled);
}
function catchOf(promise, onRejected) {
    return promise.catch(onRejected);
}
function finallyOf(promise, onFinally) {
    return promise.finally(onFinally);
}

for (let i = 0; i < 3000; ++i) {
    const promise = Promise.resolve(i);
    thenOf(promise, () => {});
    catchOf(promise, () => {});
    finallyOf(promise, () => {});
}

class Sub extends Promise {}
const original = Object.getOwnPropertyDescriptor(Promise, Symbol.species);
Object.defineProperty(Promise, Symbol.species, {
    configurable: true,
    get() {
        log("species getter");
        return Sub;
    },
});
log("species then " + name(thenOf(Promise.resolve(1), () => {})));
log("species catch " + name(catchOf(Promise.resolve(2), () => {})));
log("species finally " + name(finallyOf(Promise.resolve(3), () => {})));
Object.defineProperty(Promise, Symbol.species, original);
log("restored then " + name(thenOf(Promise.resolve(4), () => {})));
