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

// A helper returning a type name and a literal type name can meet at a phi. The result still
// compares by identity. An arbitrary string from a parameter must compare by its contents.
function typeName(x) {
    return typeof x;
}
function mergedName(x) {
    return "object" === (typeof x === "undefined" ? "undefined" : typeName(x));
}
function mixedName(x, other) {
    return "object" === (x ? typeof x : other);
}
function sameType(x, y) {
    return typeof x == typeof y;
}
// Feedback for typeName lets mergedName inline it.
jit.prepare(typeName);
jit.prepare(mergedName);
jit.prepare(mixedName);
jit.prepare(sameType);
for (let i = 0; i < 10; ++i) {
    mergedName(i & 1 ? undefined : {});
    mixedName(i & 1, "string");
    sameType(i, i & 1 ? null : i);
}
jit.compile(mergedName);
jit.compile(mixedName);
jit.compile(sameType);

// CHECK-FUNCTION: mergedName
// CHECK-PASS: graph building
// CHECK: [[NAME:v[0-9]+]] = Phi
// CHECK: = TaggedEquals ({{#0x[0-9a-f]+}}, [[NAME]])
// CHECK-NOT: StringsEqual
// CHECK-NOT: StringEqualsValue

// CHECK-FUNCTION: mixedName
// CHECK-PASS: graph building
// CHECK: StringEqualsValue

// CHECK-FUNCTION: sameType
// CHECK-PASS: graph building
// CHECK: TaggedEquals
// CHECK-NOT: StringsEqual
// CHECK-NOT: StringEqualsValue

if (!mergedName(null) || mergedName(undefined) || mergedName(1))
    throw new Error("Wrong comparison of merged type names");
if (!mixedName(false, ["obj", "ect"].join(""))) throw new Error("A dynamically built type name must compare by value");
if (!sameType(null, {}) || !sameType("a", "b") || sameType(1, 1n))
    throw new Error("Wrong comparison of two typeof results");

// A switch can test the tags directly. Only the exit at the first
// unvisited case needs the type name to continue the switch.
function classify(value) {
    switch (typeof value) {
        case "number":
            return 1;
        case "string":
            return 2;
        default:
            return 3;
    }
}
jit.prepare(classify);
for (let i = 0; i < 10; ++i) classify(i);
jit.compile(classify);

// CHECK-FUNCTION: classify
// CHECK-PASS: frame initialization
// CHECK-NOT: = Typeof (
// CHECK: TypeofIs Number
// CHECK: = Typeof (
// CHECK-NEXT: Exit NoFeedback

if (classify(4) !== 1 || classify("a") !== 2 || classify(null) !== 3)
    throw new Error("Wrong case after resuming the switch");
