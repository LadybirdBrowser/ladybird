// An inlined array builtin calls a callback it cannot inline like a call site whose single callee the callback is:
// builtins the compiler knows inline or through their runtime helpers, raw native functions and functions too large
// to inline directly. Other callbacks take the generic call.

const numbers = [1, 2, 3, 4];

function strings(array) {
    return array.map(String);
}
jit.prepare(strings);
for (let i = 0; i < 10; ++i) strings(numbers);
jit.compile(strings);
if (strings(numbers)[3] !== "4" || strings([{}])[0] !== "[object Object]") throw new Error("wrong strings");

// CHECK-FUNCTION: strings
// CHECK-PASS: graph building
// CHECK: IntegerToString
// CHECK-COUNT-0: CallNative

function truthy(array) {
    return array.filter(Boolean);
}
jit.prepare(truthy);
for (let i = 0; i < 10; ++i) truthy([0, 1, "", "a", null]);
jit.compile(truthy);
if (truthy([0, 1, "", "a", null, {}]).length !== 3) throw new Error("wrong filter");

// CHECK-FUNCTION: truthy
// CHECK-PASS: graph building
// CHECK: BranchTruthy
// CHECK-COUNT-0: CallSlowPath Call @
// CHECK-COUNT-0: CallNative

const digits = ["1", "2", "3"];
function parsed(array) {
    return array.map(Number);
}
jit.prepare(parsed);
for (let i = 0; i < 10; ++i) parsed(digits);
jit.compile(parsed);
if (parsed(digits)[2] !== 3) throw new Error("wrong numbers");

// CHECK-FUNCTION: parsed
// CHECK-PASS: graph building
// CHECK: CallIntrinsic NumberConstructor
// CHECK-COUNT-0: CallNative

const words = ["a b", "c&d"];
function encoded(array) {
    return array.map(encodeURIComponent);
}
jit.prepare(encoded);
for (let i = 0; i < 10; ++i) encoded(words);
jit.compile(encoded);
if (encoded(words).join() !== "a%20b,c%26d") throw new Error("wrong encoding");

// CHECK-FUNCTION: encoded
// CHECK-PASS: graph building
// CHECK: CallNative {{.*}}of target 0
// CHECK-COUNT-0: CallSlowPath Call @

function large(x) {
    x = (x * 31 + 1) | 0;
    x = (x * 31 + 2) | 0;
    x = (x * 31 + 3) | 0;
    x = (x * 31 + 4) | 0;
    x = (x * 31 + 5) | 0;
    x = (x * 31 + 6) | 0;
    x = (x * 31 + 7) | 0;
    x = (x * 31 + 8) | 0;
    x = (x * 31 + 9) | 0;
    x = (x * 31 + 10) | 0;
    x = (x * 31 + 11) | 0;
    x = (x * 31 + 12) | 0;
    x = (x * 31 + 13) | 0;
    x = (x * 31 + 14) | 0;
    x = (x * 31 + 15) | 0;
    x = (x * 31 + 16) | 0;
    x = (x * 31 + 17) | 0;
    x = (x * 31 + 18) | 0;
    x = (x * 31 + 19) | 0;
    x = (x * 31 + 20) | 0;
    x = (x * 31 + 21) | 0;
    x = (x * 31 + 22) | 0;
    x = (x * 31 + 23) | 0;
    x = (x * 31 + 24) | 0;
    x = (x * 31 + 25) | 0;
    x = (x * 31 + 26) | 0;
    x = (x * 31 + 27) | 0;
    x = (x * 31 + 28) | 0;
    x = (x * 31 + 29) | 0;
    x = (x * 31 + 30) | 0;
    x = (x * 31 + 31) | 0;
    x = (x * 31 + 32) | 0;
    x = (x * 31 + 33) | 0;
    x = (x * 31 + 34) | 0;
    x = (x * 31 + 35) | 0;
    x = (x * 31 + 36) | 0;
    x = (x * 31 + 37) | 0;
    x = (x * 31 + 38) | 0;
    x = (x * 31 + 39) | 0;
    x = (x * 31 + 40) | 0;
    return x;
}
function hashed(array) {
    return array.map(large);
}
jit.prepare(hashed);
for (let i = 0; i < 10; ++i) hashed(numbers);
jit.compile(hashed);
if (hashed(numbers)[0] !== large(1)) throw new Error("wrong hashes");

// CHECK-FUNCTION: hashed
// CHECK-PASS: graph building
// CHECK: CallDirect {{.*}}of target
// CHECK-COUNT-0: CallSlowPath Call @

const bound = function (x) {
    return x + this.offset;
}.bind({ offset: 1 });
function shifted(array) {
    return array.map(bound);
}
jit.prepare(shifted);
for (let i = 0; i < 10; ++i) shifted(numbers);
jit.compile(shifted);
if (shifted(numbers).join() !== "2,3,4,5") throw new Error("wrong bound calls");

// CHECK-FUNCTION: shifted
// CHECK-PASS: graph building
// CHECK: CallSlowPath Call @
// CHECK-COUNT-0: CallDirect
