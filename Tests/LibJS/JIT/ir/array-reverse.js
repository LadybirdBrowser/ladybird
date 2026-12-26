// Array.prototype.reverse calls the runtime's reverse of simple packed arrays without a native frame. The elements
// must be read anew after the call.

function reverseAndRead(array) {
    const first = array[0];
    array.reverse();
    return [first, array[0]];
}
jit.prepare(reverseAndRead);
for (let i = 0; i < 10; ++i) reverseAndRead([1, 2, i]);
jit.compile(reverseAndRead);

// CHECK-FUNCTION: reverseAndRead
// CHECK-PASS: frame initialization
// CHECK: LoadElementAt
// CHECK: CallIntrinsic ArrayPrototypeReverse
// CHECK: LoadElementAt
// CHECK-COUNT-0: CallNative

const result = reverseAndRead([1, 2, 3]);
if (result[0] !== 1 || result[1] !== 3) throw new Error("wrong elements");
const holey = reverseAndRead([1, , 3]);
if (holey[0] !== 1 || holey[1] !== 3) throw new Error("wrong holey elements");

// Other arrays, like holey ones, take the cold side of the test of the elements inline, which calls the builtin
// directly: in an inlined callee, without publishing the callee's frame.
const holeyArray = [1, , 3, 4];
function reverse(array) {
    return array.reverse();
}
function reverseHoley() {
    return reverse(holeyArray).length;
}
jit.prepare(reverseHoley);
for (let i = 0; i < 10; ++i) reverseHoley();
jit.compile(reverseHoley);
if (reverseHoley() !== 4 || holeyArray.join() !== "4,3,,1" || 2 in holeyArray) throw new Error("wrong holey reverse");

// CHECK-FUNCTION: reverseHoley
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Packed ({{v[0-9]+|#0x[0-9a-f]+}}, {{v[0-9]+|#pointer:0x[0-9a-f]+}}) -> {{b[0-9]+}}, [[COLD:b[0-9]+]]
// CHECK: CallIntrinsic ArrayPrototypeReverse
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK: CallNative {{@e1:[0-9]+}} without inlined frames
// CHECK-COUNT-1: CallNative
// CHECK-COUNT-0: CallSlowPath
