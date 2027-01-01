// Creating a row can invalidate the code. Filling it cannot, so check the
// dependency of the Math.sqrt load just once per row.
function fill(rows, width) {
    for (let y = 0; y < rows.length; ++y) {
        rows[y] = new Float64Array(width);
        for (let x = 0; x < width; ++x) rows[y][x] = Math.sqrt(x + y);
    }
}
jit.prepare(fill);
for (let i = 0; i < 10; ++i) fill(new Array(2), 5);
jit.compile(fill);

// CHECK-FUNCTION: fill
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: CallIntrinsic NewTypedArray
// CHECK: AssumeValid
// CHECK: LoadNamed
// CHECK: loop:
// CHECK-NOT: AssumeValid
// CHECK-NOT: LoadNamed
// CHECK: Float64Sqrt
// CHECK: StoreElementAt TypedArray(Float64)

const rows = new Array(2);
fill(rows, 5);
if (rows[1][3] !== 2) throw new Error("Wrong value in second row");

// A call in the loop can change Math.sqrt. Keep both the validity check
// and the load after the call.
function transform(values, visit) {
    for (let i = 0; i < values.length; ++i) {
        visit(i);
        values[i] = Math.sqrt(values[i]);
    }
}

let change = false;
function replaceSquareRoot(i) {
    // A function that caught an exception stays out of line.
    try {
        throw i;
    } catch {}
    if (i === 1 && change) Math.sqrt = x => x + 1;
}

jit.prepare(transform);
for (let i = 0; i < 10; ++i) transform(new Float64Array([1, 4, 9]), replaceSquareRoot);
jit.compile(transform);

// CHECK-FUNCTION: transform
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: CallDirect
// CHECK: AssumeValid
// CHECK: LoadNamed
// CHECK: Float64Sqrt

const squareRoot = Math.sqrt;
const values = new Float64Array([1, 4, 9]);
change = true;
transform(values, replaceSquareRoot);
Math.sqrt = squareRoot;
if (values.join() !== "1,5,10") throw new Error("Read stale Math.sqrt");
