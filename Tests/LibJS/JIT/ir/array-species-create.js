// Array.prototype.map and filter, which are written in JavaScript and inlined, make their arrays with ArraySpeciesCreate,
// which compiled code calls through its runtime helper, without a native frame. The one native call left is the cold
// slow path, for the arrays the helper declines.

const array = [1, 2, 3];
function mapped(i) {
    return array.map(x => x + i)[1];
}
function filtered(i) {
    return array.filter(x => x > i).length;
}
jit.prepare(mapped);
jit.prepare(filtered);
for (let i = 0; i < 10; ++i) {
    mapped(i);
    filtered(i);
}
jit.compile(mapped);
jit.compile(filtered);
if (mapped(1) !== 3 || filtered(1) !== 2) throw new Error("wrong result");

// CHECK-FUNCTION: mapped
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ArraySpeciesCreate (#undefined,
// CHECK-NOT: CallNative
// CHECK: cold:
// CHECK-COUNT-1: CallNative

// CHECK-FUNCTION: filtered
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ArraySpeciesCreate (#undefined,
// CHECK-NOT: CallNative
// CHECK: cold:
// CHECK-COUNT-1: CallNative
