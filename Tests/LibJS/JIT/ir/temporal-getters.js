// Reads of the fields of Temporal objects through the getters of their
// prototypes call the runtime helper of the getter, without a native frame.
// The fields never change, so the lookups can leave loops.

function fields(duration, time, dateTime, instant, zoned) {
    return (
        duration.years +
        duration.nanoseconds +
        time.hour +
        time.nanosecond +
        dateTime.minute +
        instant.epochMilliseconds +
        zoned.epochMilliseconds
    );
}
const duration = new Temporal.Duration(1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
const time = new Temporal.PlainTime(1, 2, 3, 4, 5, 6);
const dateTime = new Temporal.PlainDateTime(2026, 12, 22, 1, 2, 3);
const instant = new Temporal.Instant(1766400000123456789n);
const zoned = new Temporal.ZonedDateTime(-1234567890123n, "UTC");
jit.prepare(fields);
for (let i = 0; i < 10; ++i) fields(duration, time, dateTime, instant, zoned);
jit.compile(fields);

// CHECK-FUNCTION: fields
// CHECK-PASS: graph building
// CHECK: CallIntrinsic TemporalGetter(DurationYears) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(DurationNanoseconds) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(PlainTimeHour) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(PlainTimeNanosecond) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(PlainDateTimeMinute) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(InstantEpochMilliseconds) ({{v[0-9]+}})
// CHECK: CallIntrinsic TemporalGetter(ZonedDateTimeEpochMilliseconds) ({{v[0-9]+}})
// CHECK-COUNT-0: CallNativeAccessor

function sumHours(time, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += time.hour;
    return sum;
}
jit.prepare(sumHours);
for (let i = 0; i < 10; ++i) sumHours(time, 3);
jit.compile(sumHours);

// CHECK-FUNCTION: sumHours
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic TemporalGetter(PlainTimeHour)
// CHECK: loop:
// CHECK-NOT: CallIntrinsic TemporalGetter
// CHECK: Return

if (fields(duration, time, dateTime, instant, zoned) !== 1766398765575 || sumHours(time, 5) !== 5)
    throw new Error("wrong result");
