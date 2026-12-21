// The accessors of DataView.prototype that read integers and floats of 32 or 64 bits read the bytes of the view
// inline, after checks of the receiver, the index and both ends of the value against the byte length. Constant byte
// orders take no code, and other ones branch on the int32 or boolean flag. Float16 and BigInt values are read through
// runtime helpers.

const view = new DataView(new ArrayBuffer(16), 4);

function readInt32(view, index) {
    return view.getInt32(index);
}
jit.prepare(readInt32);
for (let i = 0; i < 10; ++i) readInt32(view, i & 7);
jit.compile(readInt32);
if (readInt32(view, 0) !== 0) throw new Error("wrong value");

// CHECK-FUNCTION: readInt32
// CHECK-PASS: graph building
// CHECK: RefineObject
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = CellAddress
// CHECK: BranchDataView ([[ADDRESS]])
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadTypedArrayLength
// CHECK: [[DATA:v[0-9]+]]:pointer = TypedArrayDataAddress
// CHECK: BranchIndexInBounds ({{v[0-9]+}}, [[LENGTH]])
// CHECK: [[LAST:v[0-9]+]]:int32 = Int32WrappingAdd ({{v[0-9]+}}, #i32:3)
// CHECK: BranchIndexInBounds ([[LAST]], [[LENGTH]])
// CHECK: [[REFINED:v[0-9]+]]:int32 = RefineIndexInBounds
// CHECK: LoadDataViewValue Int32 ([[DATA]], [[REFINED]], #i32:0, [[ADDRESS]])
// CHECK: BoxInt32
// CHECK: Exit SlowPath

function readFloat64(view, index, littleEndian) {
    return view.getFloat64(index, littleEndian);
}
jit.prepare(readFloat64);
for (let i = 0; i < 10; ++i) readFloat64(view, i & 3, (i & 1) === 0);
jit.compile(readFloat64);
if (readFloat64(view, 0, true) !== 0) throw new Error("wrong value");

// CHECK-FUNCTION: readFloat64
// CHECK-PASS: graph building
// CHECK: RefineInt32OrBoolean
// CHECK-NEXT: [[FLAG:v[0-9]+]]:int32 = UnboxInt32
// CHECK: LoadDataViewValue Float64 ({{v[0-9]+}}, {{v[0-9]+}}, [[FLAG]], {{v[0-9]+}})
// CHECK: BoxFloat64

function readUint32LittleEndian(view, index) {
    return view.getUint32(index, true);
}
jit.prepare(readUint32LittleEndian);
for (let i = 0; i < 10; ++i) readUint32LittleEndian(view, i & 7);
jit.compile(readUint32LittleEndian);
if (readUint32LittleEndian(view, 0) !== 0) throw new Error("wrong value");

// CHECK-FUNCTION: readUint32LittleEndian
// CHECK-PASS: graph building
// CHECK: LoadDataViewValue Int32 ({{v[0-9]+}}, {{v[0-9]+}}, #i32:1, {{v[0-9]+}})
// CHECK: Uint32ToFloat64

function readBigInt64(view, index) {
    return view.getBigInt64(index, true);
}
jit.prepare(readBigInt64);
for (let i = 0; i < 10; ++i) readBigInt64(view, i & 3);
jit.compile(readBigInt64);
if (readBigInt64(view, 0) !== 0n) throw new Error("wrong value");

// CHECK-FUNCTION: readBigInt64
// CHECK-PASS: graph building
// CHECK: [[VALUE:v[0-9]+]] = CallIntrinsic DataViewPrototypeGetBigInt64 ({{v[0-9]+}}, {{v[0-9]+}}, #i32:1)
// CHECK-NEXT: BranchTaggedEquals ([[VALUE]], #empty)

// A site that took its slow path once, for an index out of bounds, keeps reading inline once recompiled, and calls
// the builtin for such indices.

function readOnce(view, index) {
    try {
        return view.getInt16(index);
    } catch {
        return "threw";
    }
}
jit.prepare(readOnce);
for (let i = 0; i < 10; ++i) readOnce(view, i & 7);
jit.compile(readOnce);
if (readOnce(view, 11) !== "threw") throw new Error("no RangeError");
jit.discard(readOnce);
jit.compile(readOnce);
if (readOnce(view, 11) !== "threw" || readOnce(view, 2) !== 0) throw new Error("wrong value");

// CHECK-FUNCTION: readOnce
// CHECK-PASS: graph building
// CHECK: LoadDataViewValue Int16
// CHECK: CallSlowPath Call
