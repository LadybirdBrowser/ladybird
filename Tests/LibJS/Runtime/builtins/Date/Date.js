test("basic functionality", () => {
    expect(Date).toHaveLength(7);
    expect(Date.name === "Date");
    expect(Date.prototype).not.toHaveProperty("length");
});

test("string constructor", () => {
    // The string constructor is the same as calling the timestamp constructor with the result of Date.parse(arguments).
    // Since that has exhaustive tests in Date.parse.js, just do some light smoke testing here.
    expect(new Date("2017-09-07T21:08:59.001Z").toISOString()).toBe("2017-09-07T21:08:59.001Z");
});

test("timestamp constructor", () => {
    // The timestamp constructor takes a timestamp in milliseconds since the start of the epoch, in UTC.

    // 50 days and 1234 milliseconds after the start of the epoch.
    let timestamp = 50 * 24 * 60 * 60 * 1000 + 1234;

    let date = new Date(timestamp);
    expect(date.getTime()).toBe(timestamp); // getTime() returns the timestamp in UTC.
    expect(date.getUTCMilliseconds()).toBe(234);
    expect(date.getUTCSeconds()).toBe(1);
    expect(date.getUTCFullYear()).toBe(1970);
    expect(date.getUTCMonth()).toBe(1); // Feb

    date = new Date(NaN);
    expect(date.getTime()).toBe(NaN);
    date = new Date(undefined);
    expect(date.getTime()).toBe(NaN);
    date = new Date("");
    expect(date.getTime()).toBe(NaN);
});

test("tuple constructor", () => {
    // The tuple constructor takes a date in local time.
    expect(new Date(2019, 11).getFullYear()).toBe(2019);
    expect(new Date(2019, 11).getMonth()).toBe(11);
    expect(new Date(2019, 11).getDate()).toBe(1); // getDay() returns day of week, getDate() returns day in month
    expect(new Date(2019, 11).getHours()).toBe(0);
    expect(new Date(2019, 11).getMinutes()).toBe(0);
    expect(new Date(2019, 11).getSeconds()).toBe(0);
    expect(new Date(2019, 11).getMilliseconds()).toBe(0);
    expect(new Date(2019, 11).getDay()).toBe(0);

    let date = new Date(2019, 11, 15, 9, 16, 14, 123); // Note: Month is 0-based.
    expect(date.getFullYear()).toBe(2019);
    expect(date.getMonth()).toBe(11);
    expect(date.getDate()).toBe(15);
    expect(date.getHours()).toBe(9);
    expect(date.getMinutes()).toBe(16);
    expect(date.getSeconds()).toBe(14);
    expect(date.getMilliseconds()).toBe(123);
    expect(date.getDay()).toBe(0);

    // getTime() returns a time stamp in UTC, but we can at least check it's in the right interval, which will be true independent of the local timezone if the range is big enough.
    let timestamp_lower_bound = 1575072000000; // 2019-12-01T00:00:00Z
    let timestamp_upper_bound = 1577750400000; // 2019-12-31T00:00:00Z
    expect(date.getTime()).toBeGreaterThan(timestamp_lower_bound);
    expect(date.getTime()).toBeLessThan(timestamp_upper_bound);

    date = new Date(NaN, 11, 15, 9, 16, 14, 123);
    expect(date.getTime()).toBe(NaN);
    date = new Date(2021, 11, 15, 9, 16, 14, undefined);
    expect(date.getTime()).toBe(NaN);
});

test("tuple constructor overflow", () => {
    let date = new Date(2019, 13, 33, 30, 70, 80, 2345);
    expect(date.getFullYear()).toBe(2020);
    expect(date.getMonth()).toBe(2);
    expect(date.getDate()).toBe(5);
    expect(date.getHours()).toBe(7);
    expect(date.getMinutes()).toBe(11);
    expect(date.getSeconds()).toBe(22);
    expect(date.getMilliseconds()).toBe(345);
    expect(date.getDay()).toBe(4);

    date = new Date(2019, -13, -33, -30, -70, -80, -2345);
    expect(date.getFullYear()).toBe(2017);
    expect(date.getMonth()).toBe(9);
    expect(date.getDate()).toBe(26);
    expect(date.getHours()).toBe(16);
    expect(date.getMinutes()).toBe(48);
    expect(date.getSeconds()).toBe(37);
    expect(date.getMilliseconds()).toBe(655);
    expect(date.getDay()).toBe(4);
});

test("tuple constructor with a day far outside the time value range", () => {
    expect(new Date(2000, 0, 1e12).getTime()).toBeNaN();
    expect(new Date(2000, 0, -1e12).getTime()).toBeNaN();
    expect(new Date(2000, 0, 1).setDate(1e12)).toBeNaN();
    expect(new Date(2000, 0, 1).setDate(-1e12)).toBeNaN();
});

test("time zone gap", () => {
    const originalTimeZone = setTimeZone("Europe/London");

    const date = new Date(2026, 2, 29, 1, 30, 0);
    expect(date.getFullYear()).toBe(2026);
    expect(date.getMonth()).toBe(2);
    expect(date.getDate()).toBe(29);
    expect(date.getHours()).toBe(2); // Jumps one hour ahead.
    expect(date.getMinutes()).toBe(30);
    expect(date.getSeconds()).toBe(0);

    setTimeZone(originalTimeZone);
});

test("toString shows the UTC offset of the time value, not of the local time", () => {
    const originalTimeZone = setTimeZone("America/New_York");

    // One hour after the change to daylight saving time.
    const date = new Date(Date.UTC(2026, 2, 8, 8, 0));
    expect(date.toString()).toBe("Sun Mar 08 2026 04:00:00 GMT-0400 (Eastern Daylight Time)");
    expect(Date.parse(date.toString())).toBe(date.getTime());

    setTimeZone(originalTimeZone);
});

test("toString in the last second before a transition that is before the epoch", () => {
    const originalTimeZone = setTimeZone("America/New_York");
    try {
        // Daylight saving time ended at 06:00 UTC on October 26, 1969.
        const transition = Date.UTC(1969, 9, 26, 6);
        expect(new Date(transition - 1).toString().startsWith("Sun Oct 26 1969 01:59:59 GMT-0400 ")).toBeTrue();
        expect(new Date(transition).toString().startsWith("Sun Oct 26 1969 01:00:00 GMT-0500 ")).toBeTrue();
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("local time in a gap or overlap in 2500", () => {
    const originalTimeZone = setTimeZone("Australia/Sydney");
    try {
        expect(new Date(2500, 3, 4, 2, 30).toISOString()).toBe("2500-04-03T15:30:00.000Z");
        expect(new Date(2500, 9, 3, 2, 30).toISOString()).toBe("2500-10-02T16:30:00.000Z");
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("local time on both sides of a time zone transition", () => {
    const originalTimeZone = setTimeZone("America/New_York");
    try {
        // Daylight saving time starts at 07:00 UTC on March 8, 2026 and ends at 06:00 UTC on November 1, 2026.
        const start = Date.UTC(2026, 2, 8, 7);
        const end = Date.UTC(2026, 10, 1, 6);
        const expectations = [
            [start - 1, 300, 1],
            [start, 240, 3],
            [end - 1, 240, 1],
            [end, 300, 1],
        ];

        // In time order, and then in the opposite order.
        for (const [time, timezoneOffset, hours] of [...expectations, ...expectations.toReversed()]) {
            expect(new Date(time).getTimezoneOffset()).toBe(timezoneOffset);
            expect(new Date(time).getHours()).toBe(hours);
        }
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("UTC time of a local time on both sides of a time zone transition", () => {
    const originalTimeZone = setTimeZone("America/New_York");
    try {
        // The clocks go from 02:00 to 03:00 on March 8, 2026 and from 02:00 back to 01:00 on November 1, 2026.
        const expectations = [
            [[2026, 2, 8, 1, 59, 59, 999], Date.UTC(2026, 2, 8, 6, 59, 59, 999)],
            [[2026, 2, 8, 2, 0], Date.UTC(2026, 2, 8, 7, 0)],
            [[2026, 2, 8, 2, 59, 59, 999], Date.UTC(2026, 2, 8, 7, 59, 59, 999)],
            [[2026, 2, 8, 3, 0], Date.UTC(2026, 2, 8, 7, 0)],
            [[2026, 10, 1, 0, 59, 59, 999], Date.UTC(2026, 10, 1, 4, 59, 59, 999)],
            [[2026, 10, 1, 1, 0], Date.UTC(2026, 10, 1, 5, 0)],
            [[2026, 10, 1, 1, 59, 59, 999], Date.UTC(2026, 10, 1, 5, 59, 59, 999)],
            [[2026, 10, 1, 2, 0], Date.UTC(2026, 10, 1, 7, 0)],
        ];

        // In time order, and then in the opposite order.
        for (const [fields, time] of [...expectations, ...expectations.toReversed()]) {
            expect(new Date(...fields).getTime()).toBe(time);
        }
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("local time across a day that the time zone skips", () => {
    const originalTimeZone = setTimeZone("Pacific/Apia");
    try {
        // Samoa went from UTC-10 to UTC+14 at 10:00 UTC on December 30, 2011, which skips that day.
        const transition = Date.UTC(2011, 11, 30, 10);
        expect(new Date(transition - 1).getDate()).toBe(29);
        expect(new Date(transition).getDate()).toBe(31);
        expect(new Date(2011, 11, 29, 23, 59, 59, 999).getTime()).toBe(transition - 1);
        expect(new Date(2011, 11, 30, 12).getTime()).toBe(Date.UTC(2011, 11, 30, 22));
        expect(new Date(2011, 11, 31).getTime()).toBe(transition);
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("local time in many years, in both directions", () => {
    const originalTimeZone = setTimeZone("America/New_York");
    try {
        // More years than the number of UTC offset periods that the runtime remembers, each one two times.
        for (let pass = 0; pass < 2; ++pass) {
            for (let year = 1980; year < 2280; ++year) {
                expect(new Date(Date.UTC(year, 0, 15, 12)).getHours()).toBe(7);
                expect(new Date(Date.UTC(year, 6, 15, 12)).getHours()).toBe(8);
                expect(new Date(year, 0, 15, 7).getTime()).toBe(Date.UTC(year, 0, 15, 12));
                expect(new Date(year, 6, 15, 8).getTime()).toBe(Date.UTC(year, 6, 15, 12));
            }
        }
    } finally {
        setTimeZone(originalTimeZone);
    }
});

test("a time zone change replaces the remembered UTC offsets", () => {
    const originalTimeZone = setTimeZone("America/New_York");
    try {
        const date = new Date(Date.UTC(2026, 6, 1, 12));
        expect(date.getHours()).toBe(8);
        expect(new Date(2026, 6, 1, 8).getTime()).toBe(date.getTime());

        setTimeZone("Asia/Tokyo");
        expect(date.getHours()).toBe(21);
        expect(new Date(2026, 6, 1, 21).getTime()).toBe(date.getTime());
    } finally {
        setTimeZone(originalTimeZone);
    }
});
