// Compiled code that calls Promise.prototype.then and Promise.resolve through runtime helpers must read a replaced
// Promise.prototype.constructor, as the interpreter does. Replacing it stops the realm from taking the fast paths that
// skip it, so this program replaces it in a realm of its own, after a warm-up that took them.

const log = message => console.log(message);
const name = value => (value instanceof Promise ? Object.getPrototypeOf(value).constructor.name : typeof value);

function thenOf(promise, onFulfilled) {
    return promise.then(onFulfilled);
}
function resolveOf(constructor, value) {
    return constructor.resolve(value);
}

for (let i = 0; i < 3000; ++i) {
    const promise = Promise.resolve(i);
    thenOf(promise, () => {});
    resolveOf(Promise, promise);
    resolveOf(Promise, i);
}

class Sub extends Promise {}
const settled = Promise.resolve(2);
const original = Object.getOwnPropertyDescriptor(Promise.prototype, "constructor");
Object.defineProperty(Promise.prototype, "constructor", {
    configurable: true,
    get() {
        log("constructor getter");
        return Sub;
    },
});
// NB: Resolve comes first: the then of the promise exits the compiled code, since %Promise.prototype% changed, and the
//     builtin then finds out about the replacement for the realm.
log("prototype constructor resolved " + (resolveOf(Promise, settled) === settled));
log("prototype constructor then " + name(thenOf(Promise.resolve(1), () => {})));
Object.defineProperty(Promise.prototype, "constructor", original);
log("restored then " + name(thenOf(Promise.resolve(3), () => {})));
