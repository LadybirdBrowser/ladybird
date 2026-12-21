// Compiled code calls Date.prototype.setTime and Date.parse, and constructs
// new Date() and new Date(number), without a native frame, with the same
// functions the builtins use.

const times = [0, -0, 1.5, -1.5, 1.7e12 + 0.25, 8.64e15, 8.64e15 + 1, -8.64e15, -8.64e15 - 1, Infinity, NaN, 2 ** 31];

function compiled(source, warmUp) {
    const f = new Function("value", source);
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(warmUp(i));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

test("compiled setTime clips the time like the builtin", () => {
    const setTime = compiled("return [value.date.setTime(value.time), value.date.getTime()];", i => ({
        date: new Date(0),
        time: i,
    }));
    const date = new Date(0);
    for (const time of times) {
        const expected = new Date(0).setTime(time);
        const [result, after] = setTime({ date, time });
        expect(result).toBe(expected);
        expect(after).toBe(expected);
        expect(Object.is(result, -0)).toBeFalse();
    }
    if (!jit.forcesExits) expect(jit.exitCount(setTime)).toBe(0);
});

test("compiled setTime checks the this value before it converts the time", () => {
    const setTime = compiled("return Date.prototype.setTime.call(value.date, value.time);", i => ({
        date: new Date(0),
        time: i,
    }));
    let conversions = 0;
    const time = {
        valueOf() {
            ++conversions;
            return 12.75;
        },
    };
    for (const notDate of [{}, Object.create(Date.prototype), new Proxy(new Date(0), {}), 1, undefined])
        expect(() => setTime({ date: notDate, time })).toThrowWithMessage(TypeError, "Not an object of type Date");
    expect(conversions).toBe(0);
    const date = new Date(0);
    expect(setTime({ date, time })).toBe(12);
    expect(conversions).toBe(1);
    expect(date.getTime()).toBe(12);
    expect(setTime({ date, time: "34" })).toBe(34);
    expect(setTime({ date, time: 56 })).toBe(56);
    expect(date.getTime()).toBe(56);
});

test("a compiled setTime keeps its fast path after a time that is no number", () => {
    const date = new Date(0);
    const setTime = compiled("return value.date.setTime(value.time);", i => ({ date, time: i }));
    const exits = jit.exitCount(setTime);
    expect(setTime({ date, time: "100" })).toBe(100);
    for (let i = 0; i < 100; ++i) expect(setTime({ date, time: i * 1000 })).toBe(i * 1000);
    expect(setTime({ date, time: null })).toBe(0);
    if (!jit.forcesExits) expect(jit.exitCount(setTime)).toBe(exits);
});

test("compiled constructs of Date make what the constructor makes", () => {
    const construct = compiled("return new Date(value);", i => i * 1e9);
    for (const time of [...times, "1000", "2024-03-10T07:00:00Z", "nonsense", new Date(1234), true, null]) {
        const date = construct(time);
        expect(Object.getPrototypeOf(date)).toBe(Date.prototype);
        expect(date.getTime()).toBe(new Date(time).getTime());
    }
    expect(() => construct(5n)).toThrow(TypeError);
    expect(() => construct(Symbol())).toThrow(TypeError);
    let conversions = 0;
    const counted = {
        valueOf() {
            ++conversions;
            return 77.5;
        },
    };
    expect(construct(counted).getTime()).toBe(77);
    expect(conversions).toBe(1);

    const now = compiled("return new Date();", () => undefined);
    const date = now();
    expect(Object.getPrototypeOf(date)).toBe(Date.prototype);
    // NB: The clock of the system can go back between two reads, so this only checks that the time is near it.
    expect(Math.abs(date.getTime() - Date.now())).toBeLessThan(60 * 60 * 1000);
    expect(Number.isInteger(date.getTime())).toBeTrue();
});

test("a compiled construct keeps its fast path after an argument that is no number", () => {
    const construct = compiled("return new Date(value).getTime();", i => i);
    const exits = jit.exitCount(construct);
    expect(construct("2024-03-10T07:00:00Z")).toBe(1710054000000);
    for (let i = 0; i < 100; ++i) expect(construct(i)).toBe(i);
    expect(construct(new Date(5))).toBe(5);
    if (!jit.forcesExits) expect(jit.exitCount(construct)).toBe(exits);
});

class Other {}
class Derived extends Date {}

test("compiled constructs of Date for other new targets use their prototypes", () => {
    const reflected = compiled("return Reflect.construct(Date, [value], Other);", i => i);
    const date = reflected(5);
    expect(Object.getPrototypeOf(date)).toBe(Other.prototype);
    expect(Date.prototype.getTime.call(date)).toBe(5);
    const derived = compiled("return new Derived(value);", i => i);
    expect(Object.getPrototypeOf(derived(6))).toBe(Derived.prototype);
    expect(derived(6).getTime()).toBe(6);
    expect(Object.getPrototypeOf(new Date(7))).toBe(Date.prototype);
});

test("a compiled construct warmed up with int32 times takes other values later", () => {
    const construct = compiled("return new Date(value).getTime();", i => i * 1000);
    const later = [
        [1.75, 1],
        [-1.5, -1],
        [8.64e15 + 1, NaN],
        [NaN, NaN],
        [2 ** 40, 2 ** 40],
        ["1970-01-01T00:00:01Z", 1000],
        [new Date(9), 9],
        [{ valueOf: () => 11 }, 11],
        [-0, 0],
    ];
    for (const [value, expected] of later) expect(construct(value)).toBe(expected);
    for (let i = 0; i < 20; ++i) expect(construct(i + 0.5)).toBe(i);
});

test("compiled constructs of a replaced Date construct the replacement", () => {
    const construct = compiled("return new Date(value);", i => i);
    const OriginalDate = globalThis.Date;
    try {
        globalThis.Date = function (value) {
            this.value = value;
        };
        expect(construct(5).value).toBe(5);
    } finally {
        globalThis.Date = OriginalDate;
    }
    expect(construct(5).getTime()).toBe(5);
});

test("compiled Date.parse parses like the builtin, in every time zone", () => {
    const strings = [
        "2024-03-10T07:00:00Z",
        "2024-03-10T07:00:00.123+05:30",
        "2024-03-10",
        "2024-03-10T07:00",
        "2024-11-03T01:30:00",
        "Sun Mar 10 2024 07:00:00 GMT+0100",
        "Thu, 01 Jan 1970 00:00:00 GMT",
        "+275760-09-13T00:00:00.000Z",
        "+275760-09-13T00:00:00.001Z",
        "nonsense",
        "",
    ];
    const parse = compiled("return Date.parse(value);", () => "2024-03-10T07:00:00Z");
    for (const timeZone of ["UTC", "America/New_York", "Australia/Lord_Howe"]) {
        const originalTimeZone = setTimeZone(timeZone);
        try {
            for (const string of strings) expect(parse(string)).toBe(new Date(string).getTime());
        } finally {
            setTimeZone(originalTimeZone);
        }
    }
    let conversions = 0;
    const counted = {
        toString() {
            ++conversions;
            return "2001-02-03T04:05:06Z";
        },
    };
    expect(parse(counted)).toBe(981173106000);
    expect(conversions).toBe(1);
    expect(parse(1.7e12)).toBeNaN();
    expect(() => parse(Symbol())).toThrow(TypeError);
});
