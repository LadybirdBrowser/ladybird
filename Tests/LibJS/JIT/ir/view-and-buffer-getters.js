// The byteLength and byteOffset getters of typed arrays and DataViews, the buffer getter of DataViews and the
// byteLength getter of ArrayBuffers are called through their runtime helpers, after the checks of the receiver's shape
// and of the getter. They are lookups, which exit where the helpers decline.

function sizes(array, view, buffer) {
    return array.byteLength + array.byteOffset + view.byteLength + view.byteOffset + buffer.byteLength;
}
jit.prepare(sizes);
for (let i = 0; i < 10; ++i)
    sizes(new Int16Array(new ArrayBuffer(16), 2), new DataView(new ArrayBuffer(8), 1), new ArrayBuffer(4));
jit.compile(sizes);
if (sizes(new Int16Array(new ArrayBuffer(16), 2), new DataView(new ArrayBuffer(8), 1), new ArrayBuffer(4)) !== 28)
    throw new Error("wrong sizes");

// CHECK-FUNCTION: sizes
// CHECK-PASS: graph building
// CHECK: CheckAccessorFunction
// CHECK: [[LENGTH:v[0-9]+]] = CallIntrinsic TypedArrayPrototypeByteLength ({{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[LENGTH]], #empty) -> [[COLD:b[0-9]+]], {{b[0-9]+}}
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: Exit SlowPath
// CHECK: CallIntrinsic TypedArrayPrototypeByteOffset
// CHECK: CallIntrinsic DataViewPrototypeByteLength
// CHECK: CallIntrinsic DataViewPrototypeByteOffset
// CHECK: CallIntrinsic ArrayBufferPrototypeByteLength

function bufferOf(view) {
    return view.buffer;
}
jit.prepare(bufferOf);
for (let i = 0; i < 10; ++i) bufferOf(new DataView(new ArrayBuffer(8)));
jit.compile(bufferOf);
const buffer = new ArrayBuffer(2);
if (bufferOf(new DataView(buffer)) !== buffer) throw new Error("wrong buffer");

// CHECK-FUNCTION: bufferOf
// CHECK-PASS: graph building
// CHECK: CallIntrinsic DataViewPrototypeBuffer

// A byte length read in a loop that writes no length leaves the loop.
function fill(array) {
    for (let i = 0; i < array.byteLength; ++i) array[i] = i;
    return array[3];
}
jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill(new Uint8Array(8));
jit.compile(fill);
if (fill(new Uint8Array(8)) !== 3) throw new Error("wrong fill");

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic TypedArrayPrototypeByteLength
// CHECK: loop:
// CHECK-NOT: CallIntrinsic TypedArrayPrototypeByteLength
