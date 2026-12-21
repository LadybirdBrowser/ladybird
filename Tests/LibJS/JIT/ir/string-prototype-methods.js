// REQUIRES: inline-allocation
// String.prototype.valueOf and toString of a string are the string itself,
// which the code takes after a branch on its kind. Other receivers go to a
// cold block that makes the call.

function valueOf(s) {
    return s.valueOf() + s.toString();
}
jit.prepare(valueOf);
for (let i = 0; i < 10; ++i) valueOf("ab");
jit.compile(valueOf);

// CHECK-FUNCTION: valueOf
// CHECK-PASS: graph building
// CHECK: [[VALUE:v[0-9]+]] = RefineString
// CHECK: [[STRING:v[0-9]+]] = RefineString
// CHECK: ConcatenateStrings
// CHECK-COUNT-0: CallNative

// trimLeft and trimRight are the functions trimStart and trimEnd, which the
// code calls through their runtime helpers.

function trims(s) {
    return s.trimLeft() + s.trimRight();
}
jit.prepare(trims);
for (let i = 0; i < 10; ++i) trims(" ab ");
jit.compile(trims);

// CHECK-FUNCTION: trims
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeTrimStart ({{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeTrimEnd ({{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// String.prototype.concat of strings is a concatenation for each argument.

function concat(s, t) {
    return s.concat(t, "!");
}
jit.prepare(concat);
for (let i = 0; i < 10; ++i) concat("a", "b");
jit.compile(concat);

// CHECK-FUNCTION: concat
// CHECK-PASS: graph building
// CHECK: [[FIRST:v[0-9]+]] = ConcatenateStrings
// CHECK: ConcatenateStrings ({{v[0-9]+}}, #
// CHECK-COUNT-0: CallNative

console.log(valueOf("x"), trims(" y "), concat("a", "b"));
