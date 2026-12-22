// Compiled code skips console.assert where its condition is truthy, and calls it where it is falsy, which reports the
// assertion once. The other arguments are evaluated either way, in order, and the condition is converted without
// running code. What the code reports must be the interpreter's for conditions of every kind, also when the kinds
// change in compiled code, for calls through call() and of the function on its own, and when console.assert is
// replaced.

const log = [];
function note(name, value) {
    log.push(name);
    return value;
}

function assertWithArguments(condition, i) {
    console.assert(condition, note("message", "message " + i), note("value", i));
    return log.length;
}

function assertCondition(condition) {
    console.assert(condition);
}

function assertMessage(condition, message) {
    console.assert(condition, message);
}

function assertWithoutArguments() {
    console.assert();
}

const assertFunction = console.assert;
function assertDetached(condition, i) {
    assertFunction(condition, "detached", i);
}

function assertThroughCall(condition, i) {
    console.assert.call(null, condition, "through call", i);
}

// Conditions that hold, of one kind and then of others.
let lengths = 0;
for (let i = 0; i < 1000; ++i) lengths += assertWithArguments(i >= 0, i);
print("booleans", lengths, log.length);

const symbol = Symbol("s");
const proxy = new Proxy(
    {},
    {
        get(target, key) {
            log.push("proxy get " + String(key));
            return Reflect.get(target, key);
        },
    }
);
const converting = {
    valueOf() {
        log.push("valueOf");
        return 0;
    },
    toString() {
        log.push("toString");
        return "";
    },
    [Symbol.toPrimitive]() {
        log.push("toPrimitive");
        return 0;
    },
};
const truthy = [true, 1, -1, 0.5, "s", " ", {}, [], symbol, 1n, assertCondition, proxy, converting, new Boolean(false)];
log.length = 0;
for (let i = 0; i < 1000; ++i) assertCondition(truthy[i % truthy.length]);
for (let i = 0; i < 1000; ++i) assertMessage(truthy[i % truthy.length], "message");
print("truthy", log.length);

// Falsy conditions report the assertion, once per call, with every kind of message.
const falsy = [false, 0, -0, NaN, "", null, undefined, 0n];
for (let i = 0; i < falsy.length; ++i) assertCondition(falsy[i]);
for (let i = 0; i < falsy.length; ++i) assertMessage(falsy[i], "falsy " + i);
assertMessage(false, { object: true });
assertMessage(0, 42);
log.length = 0;
print("lengths", [assertWithArguments(false, 1), assertWithArguments(true, 2), assertWithArguments(0, 3)]);
print("evaluation order", log);

// A site that reported assertions keeps skipping the conditions that hold.
for (let i = 0; i < 1000; ++i) assertMessage(i % 250 !== 7, "every 250th " + i);

// Without arguments, the condition is undefined.
for (let i = 0; i < 3; ++i) assertWithoutArguments();

// The function on its own and through call() report the same.
for (let i = 0; i < 1000; ++i) assertDetached(i % 500 !== 3, i);
for (let i = 0; i < 1000; ++i) assertThroughCall(i % 500 !== 4, i);

// A replaced console.assert is called for every condition.
function assertReplaced(condition) {
    console.assert(condition, "replaced");
}
for (let i = 0; i < 1000; ++i) assertReplaced(true);
const originalAssert = console.assert;
let replacedCalls = 0;
console.assert = (condition, message) => {
    if (condition && message === "replaced") ++replacedCalls;
};
for (let i = 0; i < 1000; ++i) assertReplaced(true);
console.assert = originalAssert;
print("replaced", replacedCalls);
assertReplaced(false);
