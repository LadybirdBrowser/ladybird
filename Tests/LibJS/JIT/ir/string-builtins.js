// Calls of String builtins with inline paths for common arguments, and a cold slow path for the rest.

// String.fromCodePoint of an ASCII code point is the VM's string of that character. Others, and the negative ones it
// throws for, compare above it as unsigned numbers, and take the slow path.

function fromCodePoint(code) {
    return String.fromCodePoint(code);
}
jit.prepare(fromCodePoint);
for (let i = 0; i < 10; ++i) fromCodePoint(65 + i);
jit.compile(fromCodePoint);

// CHECK-FUNCTION: fromCodePoint
// CHECK-PASS: graph building
// CHECK: [[CODE:v[0-9]+]]:int32 = UnboxInt32
// CHECK-NEXT: BranchInt32Below ([[CODE]], #i32:128)
// CHECK: SingleCharacterString
// CHECK: CallSlowPath Call @

console.log(fromCodePoint(66), fromCodePoint(0x1f600));
