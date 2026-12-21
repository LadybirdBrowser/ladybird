// Compiled code computes the getters of Date.prototype with the functions the
// builtins compute them with, of the time value it loads itself.

const getterNames = [
    "getTime",
    "valueOf",
    "getDate",
    "getDay",
    "getFullYear",
    "getYear",
    "getHours",
    "getMilliseconds",
    "getMinutes",
    "getMonth",
    "getSeconds",
    "getTimezoneOffset",
    "getUTCDate",
    "getUTCDay",
    "getUTCFullYear",
    "getUTCHours",
    "getUTCMilliseconds",
    "getUTCMinutes",
    "getUTCMonth",
    "getUTCSeconds",
];

// Daylight saving time began at 07:00 UTC on March 10, 2024 and ended at 06:00
// UTC on November 3, 2024 in New York, and ended at 06:00 UTC on October 26,
// 1969. On Lord Howe Island, it moves the clock by 30 minutes, and it ended at
// 15:00 UTC on April 6, 2024 and began at 15:30 UTC on October 5, 2024.
// Kolkata is 5:30 ahead of UTC.
const timeZones = ["America/New_York", "Australia/Lord_Howe", "Asia/Kolkata"];
const timeValues = [
    Date.UTC(2024, 3, 6, 15) - 1,
    Date.UTC(2024, 3, 6, 15),
    Date.UTC(2024, 9, 5, 15, 30) - 1,
    Date.UTC(2024, 9, 5, 15, 30),
    0,
    -1,
    1,
    1.7e12 + 123,
    Date.UTC(2024, 2, 10, 7) - 1,
    Date.UTC(2024, 2, 10, 7),
    Date.UTC(2024, 10, 3, 6) - 1,
    Date.UTC(2024, 10, 3, 6),
    Date.UTC(1969, 9, 26, 6) - 1,
    Date.UTC(1969, 9, 26, 6),
    -1e12 - 999,
    8.64e15,
    -8.64e15,
    NaN,
];

// A function that calls the getter of that name on its argument, compiled
// after calls with Date objects (of class DateClass) only.
function compiledGetter(name, DateClass = Date) {
    const getter = new Function("date", `return date.${name}();`);
    jit.prepare(getter);
    for (let i = 0; i < 10; ++i) getter(new DateClass(i * 1e9));
    expect(jit.compile(getter)).toBe(jit.enabled);
    return getter;
}

function withTimeZone(timeZone, callback) {
    const originalTimeZone = setTimeZone(timeZone);
    try {
        callback();
    } finally {
        setTimeZone(originalTimeZone);
    }
}

test("compiled getters of Date objects compute what the builtins do", () => {
    class DerivedDate extends Date {}
    for (const timeZone of timeZones) {
        withTimeZone(timeZone, () => {
            for (const name of getterNames) {
                for (const DateClass of [Date, DerivedDate]) {
                    const getter = compiledGetter(name, DateClass);
                    for (const time of timeValues)
                        expect(getter(new DateClass(time))).toBe(Date.prototype[name].call(new Date(time)));
                    if (!jit.forcesExits) expect(jit.exitCount(getter)).toBe(0);
                }
            }
        });
    }
});

test("compiled getters see changes of the time value", () => {
    function setTo(date, value) {
        date.setTime(value);
    }
    // Reads the date before and after each change, which the function
    // makes directly, through a call and through another reference.
    const readsAndChanges = new Function(
        "date",
        "alias",
        "setTo",
        "value",
        `const results = [date.getTime(), date.getHours(), date.getMinutes()];
        date.setTime(value);
        results.push(date.getTime(), date.getHours(), date.getMinutes(), date.getDay());
        setTo(date, value + 1);
        results.push(date.getTime(), date.getUTCMilliseconds());
        alias.setUTCHours(5);
        results.push(date.getTime(), date.getHours(), date.getUTCHours());
        date.setTime(NaN);
        results.push(date.getTime(), date.getHours(), date.getFullYear(), date.getTimezoneOffset());
        alias.setTime(value);
        results.push(date.getTime(), date.getSeconds());
        return results;`
    );
    function expected(date, value) {
        const read = (name, at) => Date.prototype[name].call(new Date(at));
        const results = [date.getTime(), date.getHours(), date.getMinutes()];
        results.push(value, read("getHours", value), read("getMinutes", value), read("getDay", value));
        results.push(new Date(value + 1).getTime(), read("getUTCMilliseconds", value + 1));
        const atFive = new Date(value + 1).setUTCHours(5);
        results.push(atFive, read("getHours", atFive), read("getUTCHours", atFive));
        results.push(NaN, NaN, NaN, NaN);
        results.push(new Date(value).getTime(), read("getSeconds", value));
        return results;
    }
    withTimeZone("Australia/Lord_Howe", () => {
        jit.prepare(readsAndChanges);
        for (let i = 0; i < 10; ++i) {
            const date = new Date(i);
            readsAndChanges(date, date, setTo, i * 1e9);
        }
        expect(jit.compile(readsAndChanges)).toBe(jit.enabled);
        for (const value of [3600000, -3600000, 1.7e12 + 45678, 8.64e15 - 1]) {
            const date = new Date(Date.UTC(2024, 3, 6, 15));
            const before = expected(new Date(date.getTime()), value);
            expect(readsAndChanges(date, date, setTo, value)).toEqual(before);
        }
        if (!jit.forcesExits) expect(jit.exitCount(readsAndChanges)).toBe(0);
    });
});

test("compiled local getters see changes of the time zone", () => {
    const date = new Date(Date.UTC(2024, 6, 1, 12));
    const hoursInZones = new Function(
        "date",
        "zones",
        `const results = [];
        for (const zone of zones) {
            setTimeZone(zone);
            results.push(date.getHours(), date.getMinutes(), date.getTimezoneOffset(), date.getUTCHours());
        }
        return results;`
    );
    const sumOfHours = new Function(
        "date",
        "n",
        `let sum = 0;
        for (let i = 0; i < n; ++i) sum += date.getHours();
        return sum;`
    );
    withTimeZone("UTC", () => {
        jit.prepare(hoursInZones);
        jit.prepare(sumOfHours);
        for (let i = 0; i < 10; ++i) {
            hoursInZones(date, ["UTC"]);
            sumOfHours(date, 2);
        }
        expect(jit.compile(hoursInZones)).toBe(jit.enabled);
        expect(jit.compile(sumOfHours)).toBe(jit.enabled);
        const zones = ["America/New_York", "Asia/Tokyo", "Asia/Kolkata", "Australia/Lord_Howe", "UTC"];
        expect(hoursInZones(date, zones)).toEqual([
            8, 0, 240, 12, 21, 0, -540, 12, 17, 30, -330, 12, 22, 30, -630, 12, 12, 0, 0, 12,
        ]);
        expect(sumOfHours(date, 3)).toBe(36);
        setTimeZone("Asia/Tokyo");
        expect(sumOfHours(date, 3)).toBe(63);
        setTimeZone("America/New_York");
        expect(sumOfHours(date, 3)).toBe(24);
        setTimeZone("Asia/Kolkata");
        expect(sumOfHours(date, 3)).toBe(51);
    });
});

test("compiled getters throw for this values that are no Date objects", () => {
    const notDates = [
        Object.create(Date.prototype),
        {},
        [],
        1,
        "1970",
        Symbol(),
        undefined,
        null,
        new Proxy(new Date(0), {}),
        Date.prototype,
    ];
    for (const name of ["getTime", "getHours", "getUTCDay", "getTimezoneOffset"]) {
        const getter = new Function("date", `return Date.prototype.${name}.call(date);`);
        jit.prepare(getter);
        for (let i = 0; i < 10; ++i) getter(new Date(i));
        jit.compile(getter);
        for (const notDate of notDates)
            expect(() => getter(notDate)).toThrowWithMessage(TypeError, "Not an object of type Date");
        expect(getter(new Date(7200000))).toBe(Date.prototype[name].call(new Date(7200000)));
    }
});

test("a compiled getter keeps computing the value after one this value that is no Date object", () => {
    const getter = compiledGetter("getMinutes");
    expect(() => getter(Object.create(Date.prototype))).toThrow(TypeError);
    jit.discard(getter);
    expect(jit.compile(getter)).toBe(jit.enabled);
    const exits = jit.exitCount(getter);
    for (let i = 0; i < 100; ++i) expect(getter(new Date(i * 60000))).toBe(new Date(i * 60000).getMinutes());
    expect(() => getter(Object.create(Date.prototype))).toThrow(TypeError);
    expect(getter(new Date(120000))).toBe(new Date(120000).getMinutes());
    if (!jit.forcesExits) expect(jit.exitCount(getter)).toBe(exits);
});

test("compiled calls of replaced getters call the replacement", () => {
    const getter = compiledGetter("getDay");
    const original = Date.prototype.getDay;
    Date.prototype.getDay = function () {
        return "replaced";
    };
    try {
        expect(getter(new Date(0))).toBe("replaced");
    } finally {
        Date.prototype.getDay = original;
    }
    expect(getter(new Date(0))).toBe(new Date(0).getDay());
});
