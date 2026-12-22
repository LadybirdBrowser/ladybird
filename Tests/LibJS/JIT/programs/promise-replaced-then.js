// Compiled code that calls Promise.prototype.catch and finally through runtime helpers must call a replaced
// Promise.prototype.then, as the interpreter does. Replacing then stops the realm from taking the fast paths that skip
// it, so this program replaces it in a realm of its own, after a warm-up that took them.

const log = message => console.log(message);

function catchOf(promise, onRejected) {
    return promise.catch(onRejected);
}
function finallyOf(promise, onFinally) {
    return promise.finally(onFinally);
}

for (let i = 0; i < 3000; ++i) {
    const promise = Promise.resolve(i);
    catchOf(promise, () => {});
    finallyOf(promise, () => {});
}

const original = Object.getOwnPropertyDescriptor(Promise.prototype, "then");
Object.defineProperty(Promise.prototype, "then", {
    configurable: true,
    writable: true,
    value(onFulfilled, onRejected) {
        log("replaced then of " + typeof onFulfilled + " " + typeof onRejected);
        return original.value.call(this, onFulfilled, onRejected);
    },
});
catchOf(Promise.resolve(1), () => {});
finallyOf(Promise.resolve(2), () => {});
finallyOf(Promise.resolve(3), 5);
Object.defineProperty(Promise.prototype, "then", original);
catchOf(Promise.resolve(4), () => {}).then(value => log("restored then " + value));
