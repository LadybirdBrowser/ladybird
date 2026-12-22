// OPTIONS: inline-depth=1

// A construct of a native constructor, the only callee its site saw, constructs it directly in a native frame, behind
// a check of the callee, like a call of a native function calls it. Other callees take the generic construct.

function makeError(message) {
    return new Error(message);
}
jit.prepare(makeError);
for (let i = 0; i < 10; ++i) makeError("warm");
jit.compile(makeError);
const error = makeError("compiled");
if (!(error instanceof Error) || error.message !== "compiled") throw new Error("wrong error");

// CHECK-FUNCTION: makeError
// CHECK-PASS: graph building
// CHECK: CallNative
// CHECK-COUNT-0: CallSlowPath CallConstruct

// A construct that throws continues in the handler of the caller.
function makePromise(executor) {
    try {
        return new Promise(executor);
    } catch (e) {
        return e.constructor.name;
    }
}
jit.prepare(makePromise);
for (let i = 0; i < 10; ++i) makePromise(resolve => resolve());
jit.compile(makePromise);
if (makePromise(1) !== "TypeError") throw new Error("no TypeError for an executor that is no function");

// CHECK-FUNCTION: makePromise
// CHECK-PASS: graph building
// CHECK: CallNative
// CHECK-COUNT-0: CallSlowPath CallConstruct

// Another callee takes the generic construct, with its own NewTarget.
function construct(C) {
    return new C("seven");
}
jit.prepare(construct);
for (let i = 0; i < 10; ++i) construct(Error);
jit.compile(construct);
class MyError extends Error {}
const constructed = construct(MyError);
if (!(constructed instanceof MyError) || constructed.message !== "seven") throw new Error("wrong subclass instance");
if (construct(Error).message !== "seven") throw new Error("wrong error");

// CHECK-FUNCTION: construct
// CHECK-PASS: graph building
// CHECK: CallNative
// CHECK-COUNT-0: CallSlowPath CallConstruct

// In an inlined callee, the construct runs without the frames of the inlined calls it is in, and so does the slow path
// of the helper that makes empty maps, which leaves iterables to the constructor.
function innerError(message) {
    return new Error(message);
}
function innerMap(iterable) {
    return new Map(iterable);
}
function outer(value) {
    return innerError(value).message.length + innerMap(value).size;
}
jit.prepare(outer);
for (let i = 0; i < 10; ++i) outer([[i, i]]);
jit.compile(outer);
if (
    outer([
        [1, 2],
        [3, 4],
    ]) !== 9
)
    throw new Error("wrong error or map");

// CHECK-FUNCTION: outer
// CHECK-PASS: graph building
// CHECK: CallNative @{{[^ ]+}} without inlined frames
// CHECK: CallIntrinsic NewMap
// CHECK: CallNative @{{[^ ]+}} without inlined frames

// The slow path of the helper that makes empty maps constructs the constructor the site saw in a native frame too.
function makeMap(iterable) {
    return new Map(iterable);
}
jit.prepare(makeMap);
for (let i = 0; i < 10; ++i) makeMap([[i, i]]);
jit.compile(makeMap);
if (makeMap([[1, 2]]).get(1) !== 2) throw new Error("wrong map");

// CHECK-FUNCTION: makeMap
// CHECK-PASS: graph building
// CHECK: CallIntrinsic NewMap
// CHECK: CallConstruct @{{[^ ]+}} calling native
// CHECK-COUNT-0: CallNative
