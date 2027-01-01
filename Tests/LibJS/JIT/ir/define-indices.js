function writeIndex(a, i, x) {
    Object.defineProperty(a, i, { value: x });
    return a[i];
}
jit.prepare(writeIndex);
for (let i = 0; i < 20; ++i) writeIndex([1, 2], i & 1, i);
jit.compile(writeIndex);
const a = [1, 2];
if (writeIndex(a, 0, 3) !== 3) throw Error("old element");
if (jit.exitCount(writeIndex)) throw Error("exited for an array index");

// CHECK-FUNCTION: writeIndex
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ObjectDefineProperty
// CHECK-COUNT-0: CallNative
