// OPTIONS: inline-depth=1
// Promise.prototype.then, catch and finally and Promise.resolve of the realm of the code call their runtime helpers,
// without a native frame. Absent arguments are the empty value.

function thenOf(promise) {
    return promise.then(value => value);
}
function catchOf(promise) {
    return promise.catch();
}
function finallyOf(promise, onFinally) {
    return promise.finally(onFinally);
}
function resolveOf(value) {
    return Promise.resolve(value);
}
jit.prepare(thenOf);
jit.prepare(catchOf);
jit.prepare(finallyOf);
jit.prepare(resolveOf);
for (let i = 0; i < 10; ++i) {
    const promise = Promise.resolve(i);
    thenOf(promise);
    catchOf(promise);
    finallyOf(promise, () => {});
    resolveOf(promise);
    resolveOf(i);
}
jit.compile(thenOf);
jit.compile(catchOf);
jit.compile(finallyOf);
jit.compile(resolveOf);
const promise = Promise.resolve(1);
if (!(thenOf(promise) instanceof Promise) || resolveOf(promise) !== promise) throw new Error("wrong promise");
if (!(catchOf(promise) instanceof Promise) || !(finallyOf(promise, 1) instanceof Promise))
    throw new Error("wrong promise");

// CHECK-FUNCTION: thenOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic PromisePrototypeThen ({{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: catchOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic PromisePrototypeCatch ({{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: finallyOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic PromisePrototypeFinally
// CHECK-COUNT-0: CallNative

// CHECK-FUNCTION: resolveOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic PromiseResolve
// CHECK-COUNT-0: CallNative

// A call in an inlined callee of the same script calls the helper too.
function chain(promise) {
    return thenOf(promise);
}
jit.prepare(chain);
for (let i = 0; i < 10; ++i) chain(promise);
jit.compile(chain);
if (!(chain(promise) instanceof Promise)) throw new Error("wrong promise");

// CHECK-FUNCTION: chain
// CHECK-PASS: graph building
// CHECK: CallIntrinsic PromisePrototypeThen
// CHECK-COUNT-0: CallNative

// A call whose helper declined before is a native call: a promise of a subclass takes the builtin, and the helper
// declines for it where the shape check before the call lets it through.
class Sub extends Promise {}
function thenOfSub(promise) {
    return promise.then(value => value);
}
jit.prepare(thenOfSub);
const subPromise = Sub.resolve(1);
for (let i = 0; i < 10; ++i) {
    thenOfSub(promise);
    thenOfSub(subPromise);
}
jit.compile(thenOfSub);
if (!(thenOfSub(Sub.resolve(1)) instanceof Sub)) throw new Error("wrong subclass promise");
if (jit.exitCount(thenOfSub) !== 1) throw new Error("the declining helper did not exit");
jit.discard(thenOfSub);
jit.compile(thenOfSub);
if (!(thenOfSub(Sub.resolve(1)) instanceof Sub)) throw new Error("wrong subclass promise");

// CHECK-FUNCTION: thenOfSub
// CHECK-PASS: graph building
// CHECK: CallNative
// CHECK-COUNT-0: CallIntrinsic PromisePrototypeThen
