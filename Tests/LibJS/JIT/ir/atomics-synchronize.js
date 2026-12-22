// An atomic access synchronizes with other threads, which may change the time
// zone, so the local fields of a Date stay in a loop with one. Without one, they
// leave the loop.

function hoursWithLoads(date, array, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Atomics.load(array, 0) + date.getHours();
    return sum;
}
jit.prepare(hoursWithLoads);
for (let i = 0; i < 10; ++i) hoursWithLoads(new Date(2020, 0, 1, 5), new Int32Array(1), 4);
jit.compile(hoursWithLoads);
if (hoursWithLoads(new Date(2020, 0, 1, 7), new Int32Array([1]), 4) !== 32) throw new Error("wrong sum");

// CHECK-FUNCTION: hoursWithLoads
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: AtomicsLoad Int32
// CHECK: CallFloat64DateGetHours

function hours(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += date.getHours();
    return sum;
}
jit.prepare(hours);
for (let i = 0; i < 10; ++i) hours(new Date(2020, 0, 1, 5), 4);
jit.compile(hours);
if (hours(new Date(2020, 0, 1, 7), 4) !== 28) throw new Error("wrong sum");

// CHECK-FUNCTION: hours
// CHECK-PASS: loop invariant code motion
// CHECK: CallFloat64DateGetHours
// CHECK: loop:
// CHECK-NOT: CallFloat64DateGetHours
