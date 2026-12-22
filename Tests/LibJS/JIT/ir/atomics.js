// The functions of Atomics that access an element of an integer typed array do so inline, with atomic instructions,
// after checks of the receiver and of an int32 index against the length, and a switch over the kind of the typed array.
// They reach the data of typed arrays over SharedArrayBuffers too. Other kinds of elements and other operands take the
// slow path. Atomics.isLockFree tests int32 sizes against a mask, and Atomics.pause emits the spin loop hint.

const shared = new Int32Array(new SharedArrayBuffer(64));

function add(array, index, value) {
    return Atomics.add(array, index, value);
}
jit.prepare(add);
for (let i = 0; i < 10; ++i) add(shared, i & 7, i);
jit.compile(add);
if (add(shared, 0, 1) !== 8) throw new Error("wrong value");

// CHECK-FUNCTION: add
// CHECK-PASS: graph building
// CHECK: BranchTypedArray ([[ADDRESS:v[0-9]+]])
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadAtomicTypedArrayLength
// CHECK: [[OFFSET:v[0-9]+]]:pointer = LoadAtomicTypedArrayDataOffset
// CHECK: [[DATA:v[0-9]+]]:pointer = TypedArrayDataAddress ([[OFFSET]])
// CHECK: BranchIndexInBounds ({{v[0-9]+}}, [[LENGTH]])
// CHECK: [[KIND:v[0-9]+]]:int32 = LoadTypedArrayKind
// CHECK: AtomicsAdd Int32 ([[DATA]], {{v[0-9]+}}, {{v[0-9]+}}, [[ADDRESS]])
// CHECK: AtomicsAdd Uint8
// CHECK: AtomicsAdd Int8
// CHECK: AtomicsAdd Uint16
// CHECK: AtomicsAdd Int16
// CHECK: AtomicsAdd Uint32
// CHECK: Uint32ToFloat64
// CHECK-COUNT-0: CallNative

function compareExchange(array, index, expected, replacement) {
    return Atomics.compareExchange(array, index, expected, replacement);
}
jit.prepare(compareExchange);
for (let i = 0; i < 10; ++i) compareExchange(shared, i & 7, i, i + 1);
jit.compile(compareExchange);
compareExchange(shared, 0, 1, 2);

// CHECK-FUNCTION: compareExchange
// CHECK-PASS: graph building
// CHECK: AtomicsCompareExchange Int32 ({{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// A store returns its int32 operand, and a load reads the elements even inside a loop that writes nothing, since
// other threads may write them.

function storeThenSpin(array) {
    Atomics.store(array, 0, 1);
    let spins = 0;
    while (Atomics.load(array, 1) !== 0 && spins < 100) ++spins;
    return spins;
}
jit.prepare(storeThenSpin);
for (let i = 0; i < 10; ++i) storeThenSpin(shared);
jit.compile(storeThenSpin);
storeThenSpin(shared);

// CHECK-FUNCTION: storeThenSpin
// CHECK-PASS: frame initialization
// CHECK: AtomicsStore Int32
// CHECK: [[LOOP:b[0-9]+]] (pc {{[0-9]+}}) <- {{.*}} loop:
// CHECK: AtomicsLoad Int32
// CHECK: Jump [[LOOP]]

function isLockFree(size) {
    return Atomics.isLockFree(size);
}
jit.prepare(isLockFree);
for (let i = 0; i < 10; ++i) isLockFree(i);
jit.compile(isLockFree);
if (isLockFree(4) !== true) throw new Error("wrong value");

// CHECK-FUNCTION: isLockFree
// CHECK-PASS: graph building
// CHECK: Uint32Min ({{v[0-9]+}}, #i32:31)
// CHECK-COUNT-0: CallNative

function pause() {
    Atomics.pause();
}
jit.prepare(pause);
for (let i = 0; i < 10; ++i) pause();
jit.compile(pause);
pause();

// CHECK-FUNCTION: pause
// CHECK-PASS: frame initialization
// CHECK: SpinLoopHint
// CHECK-COUNT-0: CallNative
