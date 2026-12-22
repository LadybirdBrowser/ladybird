// Compiled code calls Promise.prototype.then, catch and finally and Promise.resolve of its realm through runtime
// helpers where the promise is a plain one of the realm, and calls the builtins for the rest. What the calls give, the
// order of the reaction jobs, and the steps that code can see must be the interpreter's, also for promises the
// warm-up never saw. The promise-replaced-*.js programs change the intrinsics, each in a realm of its own.

const log = message => console.log(message);
const name = value => (value instanceof Promise ? Object.getPrototypeOf(value).constructor.name : typeof value);

function thenOf(promise, onFulfilled, onRejected) {
    return promise.then(onFulfilled, onRejected);
}
function catchOf(promise, onRejected) {
    return promise.catch(onRejected);
}
function finallyOf(promise, onFinally) {
    return promise.finally(onFinally);
}
function resolveOf(constructor, value) {
    return constructor.resolve(value);
}
function attempt(f, ...args) {
    try {
        return name(f(...args));
    } catch (e) {
        return "threw " + e.constructor.name;
    }
}

let sum = 0;
for (let i = 0; i < 3000; ++i) {
    const promise = Promise.resolve(i);
    thenOf(promise, value => {
        sum += value;
    });
    catchOf(promise, () => {});
    finallyOf(promise, () => {});
    resolveOf(Promise, i);
    resolveOf(Promise, promise);
}
Promise.resolve().then(() => log("warm " + sum));

// The order of reactions of settled and pending promises, and what the promises of then, catch and finally settle to.
const fulfilled = Promise.resolve("a");
thenOf(fulfilled, value => log("then " + value));
catchOf(fulfilled, () => log("not called")).then(value => log("catch passes " + value));
finallyOf(fulfilled, () => log("finally")).then(value => log("after finally " + value));
finallyOf(fulfilled, 5).then(value => log("after uncallable finally " + value));
catchOf(Promise.reject("b"), reason => log("catch " + reason));
thenOf(Promise.reject("c"), undefined, reason => log("then rejected " + reason));
finallyOf(Promise.reject("d"), () => log("finally of rejected")).catch(reason => log("after finally " + reason));
const handled = Promise.reject("e");
catchOf(handled, () => log("first handler"));
catchOf(handled, () => log("second handler"));
let resolvePending;
const pending = new Promise(resolve => {
    resolvePending = resolve;
});
thenOf(pending, value => log("pending then " + value));
catchOf(pending, () => log("not called"));
finallyOf(pending, () => log("pending finally"));
resolvePending("late");
finallyOf(fulfilled, () => {
    throw "thrown";
}).catch(reason => log("finally threw " + reason));

// Promise.resolve of promises, primitives, thenables and objects with a then that is no function.
const resolvedPromise = Promise.resolve("p");
log("same promise " + (resolveOf(Promise, resolvedPromise) === resolvedPromise));
resolveOf(Promise, 7).then(value => log("resolved " + value));
resolveOf(Promise, { then: 5 }).then(value => log("then is " + value.then));
resolveOf(Promise, {
    then(resolve) {
        log("thenable then");
        resolve("from thenable");
    },
}).then(value => log(value));
resolveOf(Promise, {
    get then() {
        log("get then");
        return undefined;
    },
}).then(() => log("getter thenable fulfilled"));
function NotAPromise(executor) {
    executor(
        value => log("custom resolve " + value),
        () => {}
    );
}
NotAPromise.resolve = Promise.resolve;
log("constructor " + attempt(resolveOf, NotAPromise, 1));
log("non-object constructor " + attempt(resolveOf, { resolve: Promise.resolve }, 1));

// Promises of a subclass, and promises with an own then or constructor.
class Sub extends Promise {}
log("subclass then " + name(thenOf(Sub.resolve(1), () => {})));
log("subclass catch " + name(catchOf(Sub.resolve(1), () => {})));
log("subclass finally " + name(finallyOf(Sub.resolve(1), () => {})));
log("subclass resolve " + name(resolveOf(Sub, 1)));
const subPromise = Sub.resolve(1);
log("promise of subclass resolved " + (resolveOf(Promise, subPromise) === subPromise));
const ownThen = Promise.resolve(2);
ownThen.then = function (onFulfilled, onRejected) {
    log("own then");
    return Promise.prototype.then.call(this, onFulfilled, onRejected);
};
catchOf(ownThen, () => {});
finallyOf(ownThen, () => {});
const ownConstructor = Promise.resolve(3);
ownConstructor.constructor = Sub;
log("own constructor then " + name(thenOf(ownConstructor, () => {})));
log("own constructor resolved " + (resolveOf(Promise, ownConstructor) === ownConstructor));

// Values that are no promises.
log("then of object " + attempt(thenOf, { then: Promise.prototype.then }, () => {}));
const thenable = {
    then(onFulfilled, onRejected) {
        log("thenable then of " + typeof onFulfilled + " " + typeof onRejected);
        return 1;
    },
    catch: Promise.prototype.catch,
    finally: Promise.prototype.finally,
};
log("catch of thenable " + attempt(catchOf, thenable, () => {}));
log("finally of thenable " + attempt(finallyOf, thenable, () => {}));
Number.prototype.finally = Promise.prototype.finally;
log("finally of number " + attempt(finallyOf, 1, () => {}));
delete Number.prototype.finally;
