// The accessors of DataView.prototype that write integers and floats of 32 or 64 bits write the bytes of the view
// inline, after the checks of reads, for int32 and double values of integers (wrapped like ToInt32 does) and numbers
// of floats. Float16 and BigInt values are written through runtime helpers.

const view = new DataView(new ArrayBuffer(16), 4);

function writeInt16(view, index, value) {
    view.setInt16(index, value);
}
jit.prepare(writeInt16);
for (let i = 0; i < 10; ++i) writeInt16(view, i & 7, i * 1000);
jit.compile(writeInt16);
writeInt16(view, 0, -2);
if (view.getInt16(0) !== -2) throw new Error("wrong value");

// CHECK-FUNCTION: writeInt16
// CHECK-PASS: graph building
// CHECK: BranchDataView
// CHECK: [[LAST:v[0-9]+]]:int32 = Int32WrappingAdd ({{v[0-9]+}}, #i32:1)
// CHECK: BranchIndexInBounds ([[LAST]], {{v[0-9]+}})
// CHECK: [[REFINED:v[0-9]+]]:int32 = RefineIndexInBounds
// CHECK-NEXT: StoreDataViewValue Int16 ({{v[0-9]+}}, [[REFINED]], {{v[0-9]+}}, #i32:0, {{v[0-9]+}})

function writeFloat32(view, index, value, littleEndian) {
    view.setFloat32(index, value, littleEndian);
}
jit.prepare(writeFloat32);
for (let i = 0; i < 10; ++i) writeFloat32(view, i & 7, i / 3, (i & 1) === 1);
jit.compile(writeFloat32);
writeFloat32(view, 0, 1.5, true);
if (view.getFloat32(0, true) !== 1.5) throw new Error("wrong value");

// CHECK-FUNCTION: writeFloat32
// CHECK-PASS: graph building
// CHECK: BranchDouble
// CHECK: RefineInt32OrBoolean
// CHECK-NEXT: [[FLAG:v[0-9]+]]:int32 = UnboxInt32
// CHECK: StoreDataViewValue Float32 ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, [[FLAG]], {{v[0-9]+}})

function writeBigUint64(view, index, value) {
    view.setBigUint64(index, value, true);
}
jit.prepare(writeBigUint64);
for (let i = 0; i < 10; ++i) writeBigUint64(view, i & 3, BigInt(i));
jit.compile(writeBigUint64);
writeBigUint64(view, 0, 5n);
if (view.getBigUint64(0, true) !== 5n) throw new Error("wrong value");

// CHECK-FUNCTION: writeBigUint64
// CHECK-PASS: graph building
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic DataViewPrototypeSetBigUint64 ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, #i32:1)
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty)

// A loop that writes a DataView reads the elements of a typed array of its buffer again after each write.

function writeAndRead(bytes, view, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        view.setUint8(1, i);
        sum += bytes[1];
    }
    return sum;
}
jit.prepare(writeAndRead);
const bytes = new Uint8Array(8);
for (let i = 0; i < 10; ++i) writeAndRead(bytes, new DataView(bytes.buffer), 4);
jit.compile(writeAndRead);
if (writeAndRead(bytes, new DataView(bytes.buffer), 4) !== 6) throw new Error("wrong sum");

// CHECK-FUNCTION: writeAndRead
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: StoreDataViewValue Uint8
// CHECK: LoadElementAt TypedArray(Uint8)
