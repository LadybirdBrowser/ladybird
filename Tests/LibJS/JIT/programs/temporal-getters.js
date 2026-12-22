// The getters of Temporal objects that the JIT calls through runtime helpers.

const durationUnits = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];
const timeUnits = ["hour", "minute", "second", "millisecond", "microsecond", "nanosecond"];

function attempt(f, ...args) {
    try {
        return String(f(...args));
    } catch (error) {
        return "threw " + error.name;
    }
}

// Every getter, on objects of its kind and on others.
const durations = [
    new Temporal.Duration(1, 2, 3, 4, 5, 6, 7, 8, 9, 10),
    new Temporal.Duration(-1, -2, -3, -4, -5, -6, -7, -8, -9, -10),
    new Temporal.Duration(0, 0, 0, 0, 0, 0, 0, 0, 0, 2 ** 53 - 1),
    new Temporal.Duration(),
];
const times = [new Temporal.PlainTime(), new Temporal.PlainTime(23, 59, 59, 999, 999, 999)];
const dateTimes = [
    new Temporal.PlainDateTime(2026, 12, 22),
    new Temporal.PlainDateTime(-271821, 4, 19, 0, 0, 0, 0, 0, 1),
    new Temporal.PlainDateTime(2000, 1, 1, 12, 30, 45, 1, 2, 3, "gregory"),
];
const epochs = [0n, 1n, -1n, 999999n, -999999n, 1000000n, -1000001n, 8640000000000000000000n, -8640000000000000000000n];
const instants = epochs.map(ns => new Temporal.Instant(ns));
const zoned = epochs.map(ns => new Temporal.ZonedDateTime(ns, "UTC"));
zoned.push(new Temporal.ZonedDateTime(1766400000123456789n, "+05:30", "japanese"));
class MyTime extends Temporal.PlainTime {}
const others = [
    {},
    1,
    "hour",
    undefined,
    null,
    Temporal.PlainTime.prototype,
    Temporal.Duration.prototype,
    Temporal.PlainDate.from("2026-12-22"),
    new Proxy(times[1], {}),
];

function getter(prototype, name) {
    return Object.getOwnPropertyDescriptor(prototype, name).get;
}
const getters = [];
for (const unit of durationUnits)
    getters.push(["Duration " + unit, getter(Temporal.Duration.prototype, unit), durations, o => o[unit]]);
getters.push([
    "Instant epochMilliseconds",
    getter(Temporal.Instant.prototype, "epochMilliseconds"),
    instants,
    o => o.epochMilliseconds,
]);
getters.push([
    "ZonedDateTime epochMilliseconds",
    getter(Temporal.ZonedDateTime.prototype, "epochMilliseconds"),
    zoned,
    o => o.epochMilliseconds,
]);
for (const unit of timeUnits)
    getters.push([
        "PlainTime " + unit,
        getter(Temporal.PlainTime.prototype, unit),
        [...times, new MyTime(7, 8, 9)],
        o => o[unit],
    ]);
for (const unit of timeUnits)
    getters.push(["PlainDateTime " + unit, getter(Temporal.PlainDateTime.prototype, unit), dateTimes, o => o[unit]]);

const allObjects = [...durations, ...times, ...dateTimes, ...instants, ...zoned, ...others];
for (const [name, get, objects, read] of getters) {
    const call = receiver => get.call(receiver);
    const results = [];
    for (let round = 0; round < 3; ++round) {
        for (const object of objects) results.push(attempt(read, object));
        for (const object of allObjects) results.push(attempt(call, object));
    }
    print(name, results.join(","));
}

// The helpers take these calls without declining.
function expectFastPaths(name, f, makeArgumentLists) {
    jit.prepare(f);
    for (const args of makeArgumentLists()) f(...args);
    jit.compile(f);
    const discards = jit.discardCount(f);
    const judged = jit.isCompiled(f) || discards === 0;
    const declined = [];
    for (const args of makeArgumentLists()) {
        const declines = jit.helperDeclineCount();
        const exits = jit.exitCount(f);
        f(...args);
        if (
            jit.enabled &&
            !jit.forcesExits &&
            judged &&
            jit.discardCount(f) === discards &&
            (!jit.isCompiled(f) || jit.exitCount(f) !== exits || jit.helperDeclineCount() !== declines)
        )
            declined.push(name + "(" + args.map(String).join(", ") + ")");
    }
    print(name, declined.length === 0 ? "fast" : "declined for " + declined.join(" | "));
}
for (const [name, , objects] of getters) {
    const unit = name.split(" ")[1];
    const read = new Function("o", "return o." + unit + ";");
    expectFastPaths(name, read, () => objects.map(object => [object]));
}

// A receiver of another kind makes the helper decline, so that the code exits, and the getter throws.
const hour = getter(Temporal.PlainTime.prototype, "hour");
const readHour = receiver => hour.call(receiver);
jit.prepare(readHour);
for (let i = 0; i < 10; ++i) readHour(times[1]);
const declineCompiled = jit.compile(readHour);
const declineDiscards = jit.discardCount(readHour);
const exitsBefore = jit.exitCount(readHour);
const declineResults = [];
for (const receiver of [dateTimes[0], durations[0], {}]) declineResults.push(attempt(readHour, receiver));
const exited = jit.exitCount(readHour) - exitsBefore;
print(
    "decline",
    declineResults.join(","),
    !jit.enabled ||
        jit.forcesExits ||
        (declineCompiled && (jit.discardCount(readHour) !== declineDiscards || exited === 3))
);
