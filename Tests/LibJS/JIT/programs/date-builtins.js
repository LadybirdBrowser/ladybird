// Compiled code calls Date.now and the getters of Date.prototype without a
// native frame. Their results must be those of the builtins for every value,
// and a replaced builtin or another callee runs instead. The clock may step
// back, so the checks of the clock only hold for any time after a fixed one
// in the past.

// 2020-01-01T00:00:00Z.
const past = 1577836800000;

// Prints the values in lines short enough for the shell to print whole.
function print(label, values) {
    for (let i = 0; i < values.length; i += 16) console.log(label, values.slice(i, i + 16).join());
}

function isTime(time) {
    return typeof time === "number" && Number.isInteger(time) && time > past && time <= 8.64e15;
}

// How many of n pairs of reads of the clock were times.
function clockReads(n) {
    let fine = 0;
    for (let i = 0; i < n; ++i) {
        const now = Date.now();
        const again = Date.now();
        if (isTime(now) && isTime(again)) ++fine;
    }
    return fine;
}

function callNow(now) {
    return now();
}

for (let round = 0; round < 3; ++round) {
    let integral = 0;
    for (let i = 0; i < 2000; ++i) if (isTime(callNow(Date.now))) ++integral;
    print("clock", [clockReads(2000), integral]);
}

// Another callee at a site that saw Date.now.
print("other callee", [callNow(() => "not the clock")]);

// Date.now replaced while compiled code calls it.
const originalNow = Date.now;
Date.now = () => 42;
print("replaced clock", [clockReads(10), callNow(Date.now)]);
Date.now = originalNow;
print("clock again", [clockReads(10)]);

// The time values of Date objects, of invalid dates and of the extremes.

const timeValues = [0, -1, 1, 1.7e12, -1e12, 2147483647, 2147483648, -2147483649, 8.64e15, -8.64e15, 8.64e15 + 1, NaN];
const dates = timeValues.map(time => new Date(time));

function times(dates) {
    const results = [];
    for (const date of dates) results.push(date.getTime(), date.valueOf(), date.getTime() === date.valueOf());
    return results;
}

// Wrong this values throw like the builtin: objects that are no Date (also
// with the shape of one), primitives and proxies of Dates.

function timeOrError(receiver) {
    try {
        return receiver.getTime();
    } catch (e) {
        return e.constructor.name;
    }
}

function timeOfOrError(receiver) {
    try {
        return Date.prototype.getTime.call(receiver);
    } catch (e) {
        return e.constructor.name;
    }
}

const notDates = [Object.create(Date.prototype), {}, 1, "1970", undefined, null, new Proxy(new Date(0), {})];

function wrongReceivers(n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        const receiver = i % 50 === 49 ? notDates[((i / 50) | 0) % notDates.length] : dates[i % dates.length];
        results.push(timeOrError(receiver), timeOfOrError(receiver));
    }
    return results;
}

// Reads after changes of the time value: directly, through a call, and
// through another reference to the same Date.

function setTo(date, time) {
    date.setTime(time);
}

function changes(date, alias, n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        results.push(date.getTime());
        date.setTime(i * 1000);
        results.push(date.getTime());
        setTo(date, -i);
        results.push(date.valueOf());
        alias.setTime(i % 3 ? i : NaN);
        results.push(date.getTime());
        alias.setUTCFullYear(2000 + i);
        results.push(date.getTime() === alias.getTime());
    }
    return results;
}

for (let round = 0; round < 3; ++round) {
    print("getTime results", times(dates));
    print("wrong receivers", wrongReceivers(2000));
    const date = new Date(0);
    print("changes", changes(date, date, 300));
}

// getTime replaced while compiled code calls it.
const originalGetTime = Date.prototype.getTime;
Date.prototype.getTime = function () {
    return "replaced";
};
print("replaced getTime", [...times(dates), timeOrError(dates[0])]);
Date.prototype.getTime = originalGetTime;
print("getTime again", times(dates));

// The other getters, of the same dates, in the time zone of the process (the
// shell cannot change it; Runtime/jit/date-getters.js checks the compiled
// getters in fixed time zones).

const getterNames = [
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

function fields(date) {
    return [
        date.getDate(),
        date.getDay(),
        date.getFullYear(),
        date.getYear(),
        date.getHours(),
        date.getMilliseconds(),
        date.getMinutes(),
        date.getMonth(),
        date.getSeconds(),
        date.getTimezoneOffset(),
        date.getUTCDate(),
        date.getUTCDay(),
        date.getUTCFullYear(),
        date.getUTCHours(),
        date.getUTCMilliseconds(),
        date.getUTCMinutes(),
        date.getUTCMonth(),
        date.getUTCSeconds(),
    ];
}

function fieldsOrError(receiver, name) {
    try {
        return receiver[name]();
    } catch (e) {
        return e.constructor.name;
    }
}

function sumOfHours(date, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) sum += date.getHours() + date.getUTCMinutes();
    return sum;
}

for (let round = 0; round < 3; ++round) {
    for (const date of dates) print("fields", fields(date));
    const date = new Date(1.7e12);
    const sums = [];
    for (let i = 0; i < 100; ++i) {
        sums.push(sumOfHours(date, 10));
        date.setTime(date.getTime() + 3725000);
    }
    print("sums", sums);
    const errors = [];
    for (const name of getterNames)
        for (const receiver of [...notDates, dates[3]]) errors.push(fieldsOrError(receiver, name));
    print("receivers", errors);
}

// setTime of every kind of time: TimeClip makes integers of numbers in range
// (-0 becomes +0) and NaN of the others. Times that are no numbers are
// converted after the this value is checked, and the slow path keeps
// converting them in order.

let conversions = [];
const clippedTimes = [
    0,
    -0,
    1.5,
    -1.5,
    8.64e15,
    8.64e15 + 1,
    -8.64e15,
    -8.64e15 - 1,
    Infinity,
    -Infinity,
    NaN,
    2 ** 31,
    7,
];
const convertedTimes = [
    "1000",
    true,
    null,
    undefined,
    {
        valueOf() {
            conversions.push("valueOf");
            return 12.75;
        },
    },
];

function setTimeOrError(receiver, time) {
    try {
        const result = receiver.setTime(time);
        return Object.is(result, -0) ? "-0" : result;
    } catch (e) {
        return e.constructor.name;
    }
}

function setTimeOfOrError(receiver, time) {
    try {
        return Date.prototype.setTime.call(receiver, time);
    } catch (e) {
        return e.constructor.name;
    }
}

function setTimes(n) {
    const date = new Date(0);
    const results = [];
    for (let i = 0; i < n; ++i) {
        const time =
            i % 40 === 39
                ? convertedTimes[((i / 40) | 0) % convertedTimes.length]
                : clippedTimes[i % clippedTimes.length];
        results.push(setTimeOrError(date, time), date.getTime());
        if (i % 97 === 96)
            results.push(setTimeOfOrError(notDates[((i / 97) | 0) % notDates.length], convertedTimes[4]));
    }
    return results;
}

for (let round = 0; round < 3; ++round) print("setTime results", setTimes(300));
print("conversions", [conversions.length]);

// new Date() reads the clock, and new Date(number) makes the date of TimeClip
// of the number; other arguments take the slow path, and a replaced Date or
// another constructor at the site constructs that.

function dateOf(value) {
    const date = new Date(value);
    return [Object.getPrototypeOf(date) === Date.prototype, date.getTime()];
}

function nowDates(n) {
    let fine = 0;
    for (let i = 0; i < n; ++i) {
        const date = new Date();
        if (Object.getPrototypeOf(date) === Date.prototype && isTime(date.getTime())) ++fine;
    }
    return fine;
}

const constructedValues = [
    ...clippedTimes,
    "2024-03-10T07:00:00Z",
    "nonsense",
    new Date(1234),
    convertedTimes[4],
    5n,
    null,
];

function constructs(n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        const value =
            i % 30 === 29
                ? constructedValues[((i / 30) | 0) % constructedValues.length]
                : clippedTimes[i % clippedTimes.length];
        try {
            results.push(...dateOf(value));
        } catch (e) {
            results.push(e.constructor.name);
        }
    }
    return results;
}

// Code that ran hot constructing dates of int32 times meets doubles,
// strings and objects only after it got compiled.
function dateOfWarmedUp(value) {
    return new Date(value).getTime();
}
for (let i = 0; i < 30; ++i) dateOfWarmedUp(i * 1000);
const laterValues = [1.75, -1.5, 8.64e15 + 1, NaN, 2 ** 40, "1970-01-01T00:00:01Z", new Date(9), { valueOf: () => 11 }];
const laterTimes = [];
for (let round = 0; round < 3; ++round) for (const value of laterValues) laterTimes.push(dateOfWarmedUp(value));
print("constructs after warm-up", laterTimes);

function constructWith(Constructor, value) {
    return new Constructor(value);
}

for (let round = 0; round < 3; ++round) {
    print("constructs", constructs(300));
    print("now dates", [nowDates(2000)]);
}
const OriginalDate = Date;
print("other constructor", [constructWith(OriginalDate, 5).getTime(), constructWith(Number, 5).valueOf()]);
print("called", [typeof OriginalDate(5), typeof OriginalDate()]);

// Date.parse of strings that parse, in UTC and in local time, and of
// strings that do not; other arguments take the slow path.

const dateStrings = [
    "2024-03-10T07:00:00Z",
    "2024-03-10T07:00:00.123+05:30",
    "2024-03-10",
    "2024-03-10T07:00",
    "Sun Mar 10 2024 07:00:00 GMT+0100",
    "+275760-09-13T00:00:00.000Z",
    "+275760-09-13T00:00:00.001Z",
    "nonsense",
    "",
];
const parsedValues = [
    1.7e12,
    undefined,
    {
        toString() {
            conversions.push("toString");
            return "2001-02-03T04:05:06Z";
        },
    },
];

function parses(n) {
    const results = [];
    for (let i = 0; i < n; ++i) {
        const value =
            i % 25 === 24 ? parsedValues[((i / 25) | 0) % parsedValues.length] : dateStrings[i % dateStrings.length];
        results.push(Date.parse(value));
    }
    results.push(Date.parse());
    return results;
}

for (let round = 0; round < 3; ++round) print("parses", parses(150));
print("conversions", [conversions.length]);

// setTime and Date.parse replaced while compiled code calls them.
const originalSetTime = Date.prototype.setTime;
Date.prototype.setTime = () => "replaced";
print("replaced setTime", [setTimeOrError(new Date(0), 5)]);
Date.prototype.setTime = originalSetTime;
const originalParse = Date.parse;
Date.parse = () => "replaced";
print("replaced parse", parses(3));
Date.parse = originalParse;
print("again", [setTimeOrError(new Date(0), 5), ...parses(3)]);
