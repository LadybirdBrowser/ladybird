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

// String.prototype.padStart and padEnd of a string and an int32 length call
// their runtime helpers, also without a fill string.

function pads(s, n) {
    return s.padStart(n, "0") + s.padEnd(n);
}
jit.prepare(pads);
for (let i = 0; i < 10; ++i) pads("ab", 4);
jit.compile(pads);

// CHECK-FUNCTION: pads
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypePadStart ({{v[0-9]+}}, {{v[0-9]+}}, #
// CHECK: CallIntrinsic StringPrototypePadEnd ({{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

// String.prototype.localeCompare of two strings, without locales and
// options, calls its runtime helper.

function compare(a, b) {
    return a.localeCompare(b);
}
jit.prepare(compare);
for (let i = 0; i < 10; ++i) compare("a", "b");
jit.compile(compare);

// CHECK-FUNCTION: compare
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeLocaleCompare ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// String.prototype.toLocaleLowerCase and toLocaleUpperCase of a string,
// without locales, call their runtime helpers.

function localeCases(s) {
    return s.toLocaleLowerCase() + s.toLocaleUpperCase();
}
jit.prepare(localeCases);
for (let i = 0; i < 10; ++i) localeCases("aB");
jit.compile(localeCases);

// CHECK-FUNCTION: localeCases
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeToLocaleLowerCase ({{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeToLocaleUpperCase ({{v[0-9]+}})
// CHECK-COUNT-0: CallNative

console.log(valueOf("x"), trims(" y "), concat("a", "b"), pads("c", 3), compare("b", "a"), localeCases("Cd"));
