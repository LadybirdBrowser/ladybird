// OPTIONS: inline-depth=1
// REQUIRES: native-calls

// A length read through a native getter in an inlined callee calls the getter directly, without the frames of the
// inlined calls it is in, rather than through the generic GetLength slow path.

const sizeGetter = Object.getOwnPropertyDescriptor(Map.prototype, "size").get;
class List extends Map {}
Object.defineProperty(List.prototype, "length", { get: sizeGetter });

function lengthOf(list) {
    return list.length;
}
function caller(list, n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += lengthOf(list);
    return sum;
}
const list = new List([
    [1, 2],
    [3, 4],
]);
jit.prepare(caller);
jit.prepare(lengthOf);
for (let i = 0; i < 10; ++i) caller(list, 10);
jit.compile(caller);
if (caller(list, 10) !== 20) throw new Error("wrong length");

// CHECK-FUNCTION: caller
// CHECK-PASS: graph building
// CHECK-NOT: CallSlowPath GetLength
// CHECK: CheckAccessorFunction
// CHECK: CallNativeAccessor @e1:{{[0-9]+}} Getter {{0x[0-9a-f]+}} without inlined frames
