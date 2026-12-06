// A jump on `typeof x === "string"` branches on whether x is a string, which tells the code after it that x is one:
// its property accesses and string builtins do not test that again.

function stringLength(s) {
    if (typeof s === "string") return s.length + s.charCodeAt(0);
    return 0;
}
jit.prepare(stringLength);
for (let i = 0; i < 10; ++i) stringLength(i & 1 ? "abc" : i);
jit.compile(stringLength);

// CHECK-FUNCTION: stringLength
// CHECK-PASS: graph building
// CHECK-NOT: TypeofIs
// CHECK: BranchString
// CHECK-PASS: check elimination
// CHECK-COUNT-1: BranchString
// CHECK-NOT: BranchObject

// A jump on `typeof x !== "undefined"` branches on whether x is undefined, with the targets swapped.

function definedOr(x, fallback) {
    if (typeof x !== "undefined") return x;
    return fallback;
}
jit.prepare(definedOr);
for (let i = 0; i < 10; ++i) definedOr(i & 1 ? i : undefined, 7);
jit.compile(definedOr);

// CHECK-FUNCTION: definedOr
// CHECK-PASS: graph building
// CHECK-NOT: TypeofIs
// CHECK: BranchUndefined

// The kinds no branch condition tests exactly keep their test: `typeof null` is "object", and callable objects are
// "function".

function isObject(x) {
    if (typeof x === "object") return 1;
    return 2;
}
jit.prepare(isObject);
for (let i = 0; i < 10; ++i) isObject(i & 1 ? null : {});
jit.compile(isObject);

// CHECK-FUNCTION: isObject
// CHECK-PASS: graph building
// CHECK: TypeofIs Object

console.log(
    stringLength("abc"),
    stringLength(5),
    stringLength(""),
    definedOr(undefined, 7),
    definedOr(null, 7),
    definedOr(0, 7),
    isObject(null),
    isObject(() => {}),
    isObject({})
);
