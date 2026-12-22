// Array.prototype.slice of simple packed arrays calls its runtime helper, without a native frame, with or without a
// start and an end, also through Function.prototype.call. Other receivers take the slow path of the call and leave the
// site its fast path.

function slices(array, i) {
    return [array.slice(), array.slice(i), array.slice(1, -1), Array.prototype.slice.call(array, i, i + 2)];
}
jit.prepare(slices);
for (let i = 0; i < 10; ++i) slices([1, 2, 3, 4], i & 1);
jit.compile(slices);

// Holey arrays and arrays with named properties, like an own constructor, take the slow path before the call.
// CHECK-FUNCTION: slices
// CHECK-PASS: frame initialization
// CHECK: BranchElementsKind Packed
// CHECK: BranchArrayWithRealmArrayPrototypeAndNoNamedProperties
// CHECK: CallIntrinsic ArrayPrototypeSlice ({{v[0-9]+}}, #i32:0, #i32:2147483647)
// CHECK: CallIntrinsic ArrayPrototypeSlice ({{v[0-9]+}}, {{v[0-9]+}}, #i32:2147483647)
// CHECK: CallIntrinsic ArrayPrototypeSlice ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic ArrayPrototypeSlice ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

if (slices([1, 2, 3, 4], -3).join(" ") !== "1,2,3,4 2,3,4 2,3 2,3") throw new Error("wrong slices");
if (
    slices([1, , 3], 0)
        .map(slice => slice.length + ":" + slice.join())
        .join(" ") !== "3:1,,3 3:1,,3 1: 2:1,"
)
    throw new Error("wrong holey slices");

// Function.prototype.call forwards to the builtin with any receiver: other receivers than simple packed arrays take the
// slow path of the call.
const slice = Array.prototype.slice;
function sliceCall(receiver, i) {
    return slice.call(receiver, i);
}
jit.prepare(sliceCall);
for (let i = 0; i < 10; ++i) sliceCall([1, 2, 3], i & 1);
jit.compile(sliceCall);

// CHECK-FUNCTION: sliceCall
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ArrayPrototypeSlice ({{v[0-9]+}}, {{v[0-9]+}}, #i32:2147483647)
// CHECK: cold
// CHECK: CallSlowPath Call

class Subclass extends Array {}
const withConstructor = [1, 2, 3];
withConstructor.constructor = Subclass;
const expected = [
    [[1, , 3], 0, "1,,3"],
    [Subclass.from([5, 6, 7]), 1, "6,7"],
    [withConstructor, 1, "2,3"],
    [{ length: 2, 0: "a", 1: "b" }, 1, "b"],
    ["xyz", 1, "y,z"],
    [new Proxy([4, 5, 6], {}), 1, "5,6"],
    [[1, 2, 3, 4], -1, "4"],
];
for (const [receiver, i, result] of expected) {
    if (sliceCall(receiver, i).join() !== result) throw new Error("wrong slice: " + sliceCall(receiver, i).join());
}
if (!(sliceCall(Subclass.from([1]), 0) instanceof Subclass)) throw new Error("wrong species");
if (!(sliceCall(withConstructor, 0) instanceof Subclass)) throw new Error("wrong constructor");
if (!jit.isCompiled(sliceCall) || jit.discardCount(sliceCall) !== 0 || jit.exitSites(sliceCall).length !== 0)
    throw new Error("the site lost its fast path");

// The copy is a new array: writes to it or to the original after the call do not show in the other.
function copyAndWrite(array) {
    const copy = array.slice();
    array[0] = 9;
    return copy[0] + array[0];
}
jit.prepare(copyAndWrite);
for (let i = 0; i < 10; ++i) copyAndWrite([1, 2]);
jit.compile(copyAndWrite);
if (copyAndWrite([1, 2]) !== 10) throw new Error("the copy shares its elements");

// CHECK-FUNCTION: copyAndWrite
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic ArrayPrototypeSlice
// CHECK: StoreElementAt
// CHECK-COUNT-0: CallNative

// Arguments objects that the code creates are no arrays: slice.call of one takes the slow path.
function sliceArguments() {
    const args = arguments;
    return Array.prototype.slice.call(args, 1);
}
function callsSliceArguments(i) {
    return sliceArguments(i, i + 1, i + 2).length;
}
jit.prepare(sliceArguments);
for (let i = 0; i < 10; ++i) sliceArguments(i, i + 1, i + 2);
jit.compile(sliceArguments);
if (sliceArguments(1, 2, 3).join() !== "2,3" || callsSliceArguments(0) !== 2) throw new Error("wrong arguments slice");
