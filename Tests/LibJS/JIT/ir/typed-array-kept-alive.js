// The data address of a typed array moves out of a loop that allocates, and nothing else in the loop refers to the
// typed array, which only a local held. The garbage collector knows no address into typed array storage, so the
// accesses in the loop take the address of the typed array itself, which keeps it (and its buffer) alive across the
// allocations.

function fill(holder, limit) {
    let array = holder.array;
    holder.array = null;
    let wrong = 0;
    let i = 0;
    while (i < 4000) {
        holder.last = [i, i, i, i];
        wrong = wrong | (array[7] ^ 0x41414141);
        array[9] = i;
        i = (i + 1) | 0;
        if (i === limit) break;
    }
    return wrong;
}
function holder() {
    return { array: new Int32Array(1 << 16).fill(0x41414141), last: null };
}
jit.prepare(fill);
for (let i = 0; i < 20; ++i) fill(holder(), 3);
jit.compile(fill);
for (let i = 0; i < 200; ++i) {
    if (fill(holder(), -1) !== 0) throw new Error("read freed typed array storage");
}

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: [[CHECKED:v[0-9]+]] = CheckElements TypedArray(Int32)
// CHECK-NEXT: [[ARRAY:v[0-9]+]]:pointer = CellAddress ([[CHECKED]])
// CHECK: [[DATA:v[0-9]+]]:pointer = TypedArrayDataAddress
// CHECK: loop:
// CHECK: AllocateArray
// CHECK-NOT: TypedArrayDataAddress
// CHECK: LoadElementAt TypedArray(Int32) ([[DATA]], #i32:7, [[ARRAY]])
// CHECK: StoreElementAt TypedArray(Int32) ([[DATA]], #i32:9, {{v[0-9]+}}, [[ARRAY]])
