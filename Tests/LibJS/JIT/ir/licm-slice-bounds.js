// OPTIONS: stress-osr

const source = [10, 20, 30, 40, 50];
const target = new Int32Array(5);

function copy(out, values, start, end) {
    for (let i = start; i < end; i++) out[i - start] = values[i];
}
jit.prepare(copy);
for (let i = 0; i < 16; ++i) copy(target, source, i % 2, 4);
jit.compile(copy);
copy(target, source, 2, 5);
if (target.join() !== "30,40,50,40,0") throw new Error("whole slice");
copy(target.subarray(0, 0), source, 4, 2);
if (jit.exitSites(copy).length) throw new Error("empty slice");

// CHECK-FUNCTION: copy
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit ([[END:v[0-9]+]],
// CHECK: CheckSliceLimit ([[ORIGIN:v[0-9]+]],
// CHECK: [[BIAS:v[0-9]+]]:int32 = Int32WrappingSub (#i32:0, [[ORIGIN]])
// CHECK: [[STOP:v[0-9]+]]:int32 = Int32Max ([[END]], [[ORIGIN]])
// CHECK: [[SPAN:v[0-9]+]]:int32 = Int32WrappingAdd ([[STOP]], [[BIAS]])
// CHECK: CheckSliceLimit ([[SPAN]],
// CHECK: loop:
// CHECK: Int32WrappingAdd ({{v[0-9]+}}, [[BIAS]])
// CHECK-COUNT-0: CheckBounds

// The positive offset rules out equality even after an OSR entry.
// Keep the bounds check on the conditional store.
function distances(out, values, base) {
    for (let i = base + 1; i < values.length; ++i) {
        const value = values[i];
        if (i == base) continue;
        out[i - base - 1] = value;
    }
}
jit.prepare(distances);
for (let i = 0; i < 16; ++i) distances(target, source, i % 2);
jit.compile(distances);
distances(target, source, -1);
if (target.join() !== "10,20,30,40,50") throw new Error("negative base");
distances(target, source, 1);
if (target.join() !== "30,40,50,40,50" || jit.exitSites(distances).length) throw new Error("positive offset");

// CHECK-FUNCTION: distances
// CHECK-PASS: refinement removal
// CHECK: [[ORIGIN:v[0-9]+]]:int32 = Int32WrappingAdd ({{v[0-9]+}}, #i32:1)
// CHECK: CheckSliceLimit ([[ORIGIN]],
// CHECK: loop:
// CHECK: [[INDEX:v[0-9]+]]:int32 = Int32WrappingAdd
// CHECK: CheckBounds ([[INDEX]],
// CHECK-COUNT-0: BranchInt32LooselyEquals

// These accesses only start once the counter reaches the window width.
function movingSum(a, n, width) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        sum = (sum + a[i]) | 0;
        if (i >= width) sum = (sum - a[i - width]) | 0;
    }
    return sum;
}

function previous(a, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        sum = (sum + a[i]) | 0;
        if (i > 0) sum = (sum - a[i - 1]) | 0;
    }
    return sum;
}

for (const f of [movingSum, previous]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) f(source, 5, 2);
    jit.compile(f);
    if (f(source, 5, 3) !== (f === movingSum ? 120 : 50) || jit.exitSites(f).length) throw new Error("sliding window");
}

// CHECK-FUNCTION: movingSum
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckSliceLimit

// CHECK-FUNCTION: previous
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckSliceLimit

// The loop stops early. A short output fails only the slice guard.
// Keep the ordinary loop guard for the input on recompilation.
function shortSlice(out, values, start, end, stop) {
    for (let i = start; i < end; i++) {
        out[i - start] = values[i];
        if (i === stop) break;
    }
}
jit.prepare(shortSlice);
for (let i = 0; i < 16; ++i) shortSlice(target, source, 1, 4, i % 2 ? 2 : 5);
jit.compile(shortSlice);
shortSlice(target.subarray(0, 2), source, 0, 4, 1);
if (target.join() !== "10,20,40,40,50" || !jit.exitSites(shortSlice)[0].startsWith("SliceBounds@"))
    throw new Error("short slice");
jit.discard(shortSlice);
jit.compile(shortSlice);

// CHECK-FUNCTION: shortSlice
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckSliceLimit

// A base below -1 can make the intermediate difference overflow.
// Keep its check even though the subscript fits.
function wider(out, values, base) {
    for (let i = base + 2; i < values.length; ++i) {
        const d = i - base;
        out[d - 2] = values[i] + d;
    }
}
jit.prepare(wider);
for (let i = 0; i < 16; ++i) wider(target, source, i % 2);
jit.compile(wider);
wider(target, source, -2);
if (target.join() !== "12,23,34,45,56" || jit.exitSites(wider).length) throw new Error("wider offset");

// CHECK-FUNCTION: wider
// CHECK-PASS: refinement removal
// CHECK: CheckSliceLimit
// CHECK: loop:
// CHECK: Int32Sub
// CHECK: Int32WrappingAdd
// CHECK-COUNT-0: CheckBounds
