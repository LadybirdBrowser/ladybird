// All ordinary writes are guarded by one elements check. A loop-invariant
// read can leave the loop if the store exits before writing to its object.
function fill(source, rows, counts) {
    let result = 0;
    for (let i = 0; i < 4; ++i) {
        result = (result + source[0]) | 0;
        counts[i]++;
        rows[i][0] = i + 5;
    }
    return result;
}

function makeRows() {
    return [new Array(2), new Array(2), new Array(2), new Array(2)];
}

jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill([3], makeRows(), new Int32Array(4));
jit.compile(fill);

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: LoadElementAt Packed
// CHECK: loop:
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK: [[ROW:v[0-9]+]] = LoadElementAt Packed
// CHECK: CheckNoAlias ({{v[0-9]+}}, [[ROW]])
// CHECK: BranchElementsKind Holey ([[ROW]], {{v[0-9]+}})

if (fill([3], makeRows(), new Int32Array(4)) !== 12) throw new Error("Wrong sum");

// The second store changes the next two reads. Resuming at the wrong
// instruction could also count an iteration twice.
const source = [3];
const rows = makeRows();
rows[1] = source;
const counts = new Int32Array(4);
const result = fill(source, rows, counts);
if (result !== 18 || counts.join() !== "1,1,1,1" || source[0] !== 6) throw new Error("Incorrect alias handling");

// Once the guard has failed, leave the read in the loop on recompilation.
function sum(values, targets) {
    let total = 0;
    for (let i = 0; i < 4; ++i) {
        total = (total + values[0]) | 0;
        targets[i][0] = i;
    }
    return total;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum([3], makeRows());
jit.compile(sum);
const values = [3];
const targets = makeRows();
targets[0] = values;
if (sum(values, targets) !== 3) throw new Error("Read a stale element");
jit.discard(sum);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: LoadElementAt Packed
// CHECK-NOT: CheckNoAlias

// Distinct views can share their storage. Even with a guard for the ordinary
// store, a read through a typed array must see writes through another view.
function update(read, write, rows) {
    let sum = 0;
    for (let i = 0; i < 4; ++i) {
        sum = (sum + read[0]) | 0;
        write[0] = i + 1;
        rows[i][0] = i;
    }
    return sum;
}
jit.prepare(update);
for (let i = 0; i < 10; ++i) update(new Int32Array(1), new Int32Array(1), makeRows());
jit.compile(update);

// CHECK-FUNCTION: update
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: LoadElementAt TypedArray(Int32)
// CHECK: StoreElementAt TypedArray(Int32)

const writer = new Int32Array(1);
if (update(new Int32Array(writer.buffer), writer, makeRows()) !== 6) throw new Error("Aliasing views");

// Checking the row on the read would guard even an iteration that never
// writes. The bounds check of the conditional store is late enough that
// resuming the read on an alias would repeat the increment.
function conditional(source, rows, counts) {
    let result = 0;
    for (let i = 0; i < 4; ++i) {
        result = (result + source[0]) | 0;
        const row = rows[i];
        if (row[1] === undefined) {
            counts[i]++;
            row[0] = i + 5;
        }
    }
    return result;
}

jit.prepare(conditional);
for (let i = 0; i < 10; ++i) {
    const rows = makeRows();
    rows[0][1] = 1;
    conditional([3, 1], rows, new Int32Array(4));
}
jit.compile(conditional);

// CHECK-FUNCTION: conditional
// CHECK-PASS: loop invariant code motion
// CHECK: LoadElementAt Packed
// CHECK: loop:
// CHECK: [[ROW:v[0-9]+]] = LoadElementAt Packed
// CHECK-NOT: CheckNoAlias
// CHECK: BranchElementsKind Holey ([[ROW]], {{v[0-9]+}})
// CHECK: StoreElementAt TypedArray(Int32)
// CHECK: CheckNoAlias ({{v[0-9]+}}, [[ROW]])
// CHECK: BranchIndexInBounds

const readOnly = [3, 1];
const readOnlyRows = makeRows();
readOnlyRows[1] = readOnly;
if (conditional(readOnly, readOnlyRows, new Int32Array(4)) !== 12 || jit.exitCount(conditional) !== 0)
    throw new Error("Exited on a read without a store");

const written = [3, undefined];
const writtenRows = makeRows();
writtenRows[1] = written;
const writtenCounts = new Int32Array(4);
if (conditional(written, writtenRows, writtenCounts) !== 18 || writtenCounts.join() !== "1,1,1,1" || written[0] !== 6)
    throw new Error("Resumed at the wrong instruction on an alias");
