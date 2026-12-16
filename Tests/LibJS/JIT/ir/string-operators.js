// REQUIRES: inline-allocation
// Adding strings concatenates them, and an integer the VM has the string of to a string concatenates its string.
// Strict equality of strings calls the runtime when the inline comparison needs their contents.
// Other types compare unequal to a string literal. Loose equality with null tests for undefined and null.

function text(a, b) {
    return a + b === "x1" || a == null;
}
jit.prepare(text);
for (let i = 0; i < 10; ++i) {
    text("x", i);
    text("y", "z");
}
jit.compile(text);

// CHECK-FUNCTION: text
// CHECK-PASS: dead code elimination
// CHECK: BranchString ([[A:v[0-9]+]])
// CHECK: [[INTEGER:v[0-9]+]]:int32 = UnboxInt32
// CHECK-NEXT: [[STRING:v[0-9]+]] = IntegerToString ([[INTEGER]])
// CHECK-NEXT: BranchTaggedNotEquals ([[STRING]], #empty)
// CHECK: [[SUM:v[0-9]+]] = ConcatenateStrings
// CHECK-NEXT: BranchTaggedNotEquals ([[SUM]], #empty)
// CHECK: CallSlowPath Add
// CHECK: = StringEqualsValue
// CHECK-NOT: CallIntrinsic ObjectIs
// CHECK-NOT: = StrictlyEquals
// CHECK: BranchNullish ([[A]])

// Adding the empty string on either side keeps the converted operand.
// Objects still take Add's slow path, with the default hint for ToPrimitive.
function prefix(value) {
    return "" + value;
}
function suffix(value) {
    return value + "";
}
for (const convert of [prefix, suffix]) {
    jit.prepare(convert);
    for (let i = 0; i < 10; ++i) {
        convert(i);
        convert("abc");
    }
    jit.compile(convert);
    if (convert(3) !== "3" || convert("abc") !== "abc" || convert({ [Symbol.toPrimitive]: hint => hint }) !== "default")
        throw new Error("Wrong string conversion");
}

// CHECK-FUNCTION: prefix
// CHECK-PASS: dead code elimination
// CHECK-COUNT-1: = IntegerToString
// CHECK-COUNT-0: = ConcatenateStrings
// CHECK-COUNT-1: = CallSlowPath Add

// CHECK-FUNCTION: suffix
// CHECK-PASS: dead code elimination
// CHECK-COUNT-1: = IntegerToString
// CHECK-COUNT-0: = ConcatenateStrings
// CHECK-COUNT-1: = CallSlowPath Add

// Strings that are no constants compare in one block too, by their contents if needed.
function same(a, b) {
    return a === b;
}
function different(a, b) {
    return a != b;
}
const long = () => ["a string that does not", "fit in a word"].join(" ");
for (const compare of [same, different]) {
    jit.prepare(compare);
    for (let i = 0; i < 10; ++i) compare(long(), long());
    jit.compile(compare);
}

// CHECK-FUNCTION: same
// CHECK-PASS: dead code elimination
// CHECK: = StringsEqual
// CHECK-NOT: CallIntrinsic ObjectIs

// CHECK-FUNCTION: different
// CHECK-PASS: dead code elimination
// CHECK: = StringsNotEqual
// CHECK-NOT: CallIntrinsic ObjectIs

if (!same(long(), long()) || same(long(), long().replace("word", "ward")) || same(long(), "a"))
    throw new Error("Wrong strict equality of strings");
if (different(long(), long()) || !different(long(), long().replace("word", "ward")) || !different(long(), "a"))
    throw new Error("Wrong loose inequality of strings");
