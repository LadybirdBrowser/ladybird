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

// String.prototype.substr of int32 positions and lengths calls the runtime's helper without a native frame. An absent
// length clamps to the rest of the string, like the undefined length the builtin reads.

function substrings(s, start, length) {
    return s.substr(start, length) + s.substr(start);
}
jit.prepare(substrings);
for (let i = 0; i < 10; ++i) substrings("hello world", i - 3, i);
jit.compile(substrings);

// CHECK-FUNCTION: substrings
// CHECK-PASS: graph building
// CHECK: CallIntrinsic StringPrototypeSubstr ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeSubstr ({{v[0-9]+}}, {{v[0-9]+}}, #i32:2147483647)

console.log(substrings("hello world", -5, 3));
