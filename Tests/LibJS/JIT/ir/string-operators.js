// REQUIRES: inline-allocation
// Adding strings concatenates them, and an integer the VM has the string of to a string concatenates its string.
// Strict equality of strings uses the SameValue helper when the inline comparison needs their contents.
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
// CHECK: [[EQUAL:v[0-9]+]] = StringEqualsValue
// CHECK-NOT: BranchTaggedEquals ([[EQUAL]], #empty)
// CHECK-NOT: CallIntrinsic ObjectIs
// CHECK-NOT: CallSlowPath StrictlyEquals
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
