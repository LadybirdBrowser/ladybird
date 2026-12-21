// Date.now() reads the system clock through the runtime, without a native
// frame. Every call reads the time anew: two calls never merge, and none
// leaves its loop.

function elapsed(n) {
    const start = Date.now();
    let last = start;
    for (let i = 0; i < n; ++i) last = Date.now();
    return last - start;
}
jit.prepare(elapsed);
for (let i = 0; i < 10; ++i) elapsed(4);
jit.compile(elapsed);
if (typeof elapsed(4) !== "number") throw new Error("no number");

// CHECK-FUNCTION: elapsed
// CHECK-PASS: loop invariant code motion
// CHECK-NOT: CallNative
// CHECK: CallFloat64DateNow
// CHECK: loop:
// CHECK: CallFloat64DateNow

// Date.prototype.getTime and valueOf load the time value of a Date object
// after checking its class, which never changes. Both calls use one load.

function timeOf(date) {
    return date.getTime() + date.valueOf();
}
jit.prepare(timeOf);
for (let i = 0; i < 10; ++i) timeOf(new Date(i));
jit.compile(timeOf);
if (timeOf(new Date(21)) !== 42) throw new Error("wrong time");

// CHECK-FUNCTION: timeOf
// CHECK-PASS: global value numbering
// CHECK: [[DATE:v[0-9]+]] = CheckDate ([[D:v[0-9]+]])
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = CellAddress ([[DATE]])
// CHECK-NEXT: [[TIME:v[0-9]+]]:float64 = LoadDateValue ([[ADDRESS]])
// CHECK-NOT: CheckDate
// CHECK-NOT: CallNative
// CHECK: Return
// CHECK-PASS: check elimination
// CHECK-COUNT-1: LoadDateValue

// Only native functions change the time value of a Date, so its load leaves a
// loop that calls none, and stays in a loop that does.

function sumTimes(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += date.getTime();
    return sum;
}
jit.prepare(sumTimes);
for (let i = 0; i < 10; ++i) sumTimes(new Date(1), 4);
jit.compile(sumTimes);
if (sumTimes(new Date(2), 4) !== 8) throw new Error("wrong sum");

// CHECK-FUNCTION: sumTimes
// CHECK-PASS: loop invariant code motion
// CHECK: CheckDate
// CHECK: LoadDateValue
// CHECK: loop:
// CHECK-NOT: LoadDateValue

function sumAndAdvance(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        sum += date.getTime();
        date.setTime(i);
    }
    return sum;
}
jit.prepare(sumAndAdvance);
for (let i = 0; i < 10; ++i) sumAndAdvance(new Date(1), 4);
jit.compile(sumAndAdvance);
if (sumAndAdvance(new Date(10), 4) !== 13) throw new Error("wrong sum");

// CHECK-FUNCTION: sumAndAdvance
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: LoadDateValue
// CHECK: CallNative

// A site where a this value that is no Date object exited before checks with a
// branch to the slow path, which throws, and keeps the load.

function timeOrThrow(date) {
    return date.getTime();
}
jit.prepare(timeOrThrow);
for (let i = 0; i < 10; ++i) timeOrThrow(new Date(i));
jit.compile(timeOrThrow);
try {
    timeOrThrow(Object.create(Date.prototype));
    throw new Error("no TypeError");
} catch (e) {
    if (!(e instanceof TypeError)) throw e;
}
jit.discard(timeOrThrow);
jit.compile(timeOrThrow);

// CHECK-FUNCTION: timeOrThrow
// CHECK-PASS: graph building
// CHECK-NOT: CheckDate
// CHECK: BranchDate ([[D:v[0-9]+]]) -> [[HOT:b[0-9]+]], [[COLD:b[0-9]+]]
// CHECK: [[HOT]] <- {{b[0-9]+}}:
// CHECK-NEXT: [[DATE:v[0-9]+]] = RefineDate ([[D]])
// CHECK-NEXT: [[ADDRESS:v[0-9]+]]:pointer = CellAddress ([[DATE]])
// CHECK-NEXT: {{v[0-9]+}}:float64 = LoadDateValue ([[ADDRESS]])
// CHECK: [[COLD]] <- {{b[0-9]+}} cold:
// CHECK-NEXT: CallSlowPath Call @
