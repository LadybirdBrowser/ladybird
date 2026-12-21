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

// Only native functions and setTime change the time value of a Date, so its
// load leaves a loop that calls none, and stays in a loop that does.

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
// CHECK: CallIntrinsic DatePrototypeSetTime
// CHECK-NOT: CallNative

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

// The other getters call the function the builtin computes its result with,
// of the time value. The local ones read the time zone with the dates, so
// they leave loops that call nothing, like the load of the time value, and
// stay in loops that call native functions, which may change either.

function sumOfFields(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += date.getHours() + date.getUTCMonth();
    return sum;
}
jit.prepare(sumOfFields);
for (let i = 0; i < 10; ++i) sumOfFields(new Date(0), 4);
jit.compile(sumOfFields);

// CHECK-FUNCTION: sumOfFields
// CHECK-PASS: loop invariant code motion
// CHECK: LoadDateValue
// CHECK: CallFloat64DateGetHours
// CHECK: CallFloat64DateGetUTCMonth
// CHECK: loop:
// CHECK-NOT: CallFloat64DateGet

function hoursAfterChanges(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        date.setMinutes(i);
        sum += date.getHours();
    }
    return sum;
}
jit.prepare(hoursAfterChanges);
for (let i = 0; i < 10; ++i) hoursAfterChanges(new Date(0), 4);
jit.compile(hoursAfterChanges);

// CHECK-FUNCTION: hoursAfterChanges
// CHECK-PASS: loop invariant code motion
// CHECK: loop:
// CHECK: CallNative
// CHECK: LoadDateValue
// CHECK: CallFloat64DateGetHours

// Getters of one Date in a row load its time value once, and again after a
// native call, which may change it.

function dateParts(date) {
    return date.getFullYear() * 10000 + date.getMonth() * 100 + date.getDate();
}
jit.prepare(dateParts);
for (let i = 0; i < 10; ++i) dateParts(new Date(i * 1e9));
jit.compile(dateParts);

// CHECK-FUNCTION: dateParts
// CHECK-PASS: check elimination
// CHECK-COUNT-1: LoadDateValue
// CHECK-COUNT-3: CallFloat64DateGet

function partsAroundChange(date) {
    const year = date.getFullYear();
    date.setTime(0);
    return year + date.getMonth() + date.getDate();
}
jit.prepare(partsAroundChange);
for (let i = 0; i < 10; ++i) partsAroundChange(new Date(i * 1e9));
jit.compile(partsAroundChange);

// CHECK-FUNCTION: partsAroundChange
// CHECK-PASS: check elimination
// CHECK-COUNT-2: LoadDateValue
// CHECK: LoadDateValue
// CHECK: CallIntrinsic DatePrototypeSetTime
// CHECK: LoadDateValue

// getYear of Annex B is a local getter like getFullYear.

function years(date) {
    return date.getYear() + date.getFullYear();
}
jit.prepare(years);
for (let i = 0; i < 10; ++i) years(new Date(i * 1e10));
jit.compile(years);

// CHECK-FUNCTION: years
// CHECK-PASS: check elimination
// CHECK-COUNT-1: LoadDateValue
// CHECK: CallFloat64DateGetYear
// CHECK: CallFloat64DateGetFullYear
// CHECK-NOT: CallNative

// new Date(number) makes the Date object of TimeClip of the number, and
// new Date() that of the time the clock says, through the runtime helper,
// without a native frame.

function stamps(n) {
    return new Date(n * 1000).getTime() + new Date().getTime();
}
jit.prepare(stamps);
for (let i = 0; i < 10; ++i) stamps(i + 0.5);
jit.compile(stamps);

// CHECK-FUNCTION: stamps
// CHECK-PASS: dead code elimination
// CHECK: CallFloat64TimeClip
// CHECK: CallIntrinsic NewDateObject
// CHECK: CallFloat64DateNow
// CHECK: CallIntrinsic NewDateObject
// CHECK-NOT: CallNative

// Date.parse of a string calls the runtime helper, which makes no cell and
// writes nothing, so the code after it keeps what it knew.

function parsedSum(string, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += Date.parse(string) + i;
    return sum;
}
jit.prepare(parsedSum);
for (let i = 0; i < 10; ++i) parsedSum("2024-03-10T07:00:00Z", 4);
jit.compile(parsedSum);

// CHECK-FUNCTION: parsedSum
// CHECK-PASS: dead code elimination
// CHECK: loop:
// CHECK: CallIntrinsic DateParse
// CHECK-NOT: CallNative
// CHECK-NOT: CallSlowPath
