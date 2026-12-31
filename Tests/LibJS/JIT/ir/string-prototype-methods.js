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

// String.prototype.replace, replaceAll and split of a string pattern call
// their runtime helpers, split also without a limit.

function replaces(s) {
    return s.replace("-", "+") + s.replaceAll("-", "") + s.split("-").length;
}
jit.prepare(replaces);
for (let i = 0; i < 10; ++i) replaces("a-b-c");
jit.compile(replaces);

// CHECK-FUNCTION: replaces
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeReplace ({{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeReplaceAll ({{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeSplit ({{v[0-9]+}}, {{[^,]+}}, #empty)
// CHECK-COUNT-0: CallNative

// So do they for replacements that are numbers or other primitives, which
// convert to strings without running code.

function templates(s, id) {
    return s.replace("{{id}}", id) + s.replaceAll("{{id}}", null) + s.replace(/{{\w+}}/g, id);
}
jit.prepare(templates);
for (let i = 0; i < 10; ++i) templates("<li id={{id}}>", i);
jit.compile(templates);

// CHECK-FUNCTION: templates
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeReplace ({{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeReplaceAll ({{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeReplace ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK-COUNT-0: CallNative

// So do they for RegExp patterns.

function regexpReplaces(s) {
    return s.replace(/-/g, "+") + s.split(/-/).length;
}
jit.prepare(regexpReplaces);
for (let i = 0; i < 10; ++i) regexpReplaces("a-b-c");
jit.compile(regexpReplaces);

// CHECK-FUNCTION: regexpReplaces
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeReplace ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeSplit ({{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

// So do replaceAll of a RegExp pattern, split with a limit, and calls
// through Function.prototype.call.

const S = String.prototype;
function moreReplaces(s, r) {
    return [
        s.replaceAll(r, "+"),
        s.split(r, 2),
        S.replace.call(s, r, "+"),
        S.replaceAll.call(s, "-", ""),
        S.split.call(s, r),
    ];
}
jit.prepare(moreReplaces);
for (let i = 0; i < 10; ++i) moreReplaces("a-b-c", /-/g);
jit.compile(moreReplaces);

// CHECK-FUNCTION: moreReplaces
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeReplaceAll ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeSplit ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeReplace ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeReplaceAll ({{v[0-9]+}}, {{[^,]+}}, {{[^,]+}})
// CHECK: CallIntrinsic StringPrototypeSplit ({{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

console.log(
    valueOf("x"),
    trims(" y "),
    concat("a", "b"),
    pads("c", 3),
    compare("b", "a"),
    localeCases("Cd"),
    replaces("x-y"),
    regexpReplaces("p-q")
);

function transform(s, count) {
    if (!s.isWellFormed()) return "invalid";
    return s.toWellFormed().normalize("NFC").repeat(count);
}
jit.prepare(transform);
for (let i = 0; i < 10; ++i) transform("é", 2);
jit.compile(transform);

// CHECK-FUNCTION: transform
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeIsWellFormed
// CHECK: CallIntrinsic StringPrototypeToWellFormed
// CHECK: CallIntrinsic StringPrototypeNormalize
// CHECK: CallIntrinsic StringPrototypeRepeat
// CHECK-COUNT-0: CallNative

// The answer is known after the string and index guards.
function unchanged(s) {
    return s.slice(0).substring().substr(0).padStart(0).padEnd(-1).repeat(1);
}
jit.prepare(unchanged);
for (let i = 0; i < 10; ++i) unchanged("abc");
jit.compile(unchanged);

// CHECK-FUNCTION: unchanged
// CHECK-PASS: graph building
// CHECK-COUNT-0: CallIntrinsic StringPrototype

console.log(unchanged("abc"));

function sliceLast(string) {
    return string.slice(-1);
}
jit.prepare(sliceLast);
for (let i = 0; i < 10; ++i) sliceLast("abc");
jit.compile(sliceLast);

// CHECK-FUNCTION: sliceLast
// CHECK-PASS: graph building
// CHECK: BranchIndexInBounds
// CHECK: LoadStringCodeUnit
// CHECK: SingleCharacterString
// CHECK-COUNT-0: CallIntrinsic StringPrototypeSlice

console.log(sliceLast("abc"), sliceLast(""), sliceLast("雪"));

function takeCharacter(iterator) {
    return iterator.next().value;
}
jit.prepare(takeCharacter);
const letters = "abcdefghijklmnop"[Symbol.iterator]();
for (let i = 0; i < 10; ++i) takeCharacter(letters);
jit.compile(takeCharacter);

// CHECK-FUNCTION: takeCharacter
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringIteratorStep
// CHECK-COUNT-0: CallIntrinsic StringIteratorPrototypeNext

console.log(takeCharacter(letters), takeCharacter(""[Symbol.iterator]()));

function unitOfCharacter(s, i) {
    return s.charAt(i).charCodeAt(0) + s.at(i).codePointAt() + s[i].charCodeAt(0);
}
jit.prepare(unitOfCharacter);
for (let i = 0; i < 10; ++i) unitOfCharacter("a雪", i % 2);
jit.compile(unitOfCharacter);

// CHECK-FUNCTION: unitOfCharacter
// CHECK-PASS: graph building
// CHECK: LoadStringCodeUnit
// CHECK: LoadStringCodeUnit
// CHECK: LoadStringCodeUnit
// CHECK-COUNT-0: SingleCharacterString
// CHECK-COUNT-0: CallIntrinsic StringFromWideCodeUnit
