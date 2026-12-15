describe("correct behavior", () => {
    test("length is 1", () => {
        expect(Temporal.Duration.prototype.round).toHaveLength(1);
    });

    test("basic functionality", () => {
        const duration = new Temporal.Duration(0, 0, 0, 21, 7, 10, 100, 200, 300, 400);
        const values = [
            ["nanosecond", "P21DT7H11M40.2003004S"],
            ["microsecond", "P21DT7H11M40.2003S"],
            ["millisecond", "P21DT7H11M40.2S"],
            ["second", "P21DT7H11M40S"],
            ["minute", "P21DT7H12M"],
            ["hour", "P21DT7H"],
            ["day", "P21D"],
        ];

        for (const [smallestUnit, durationString] of values) {
            const singularRoundedDuration = duration.round({ smallestUnit });
            const pluralRoundedDuration = duration.round({ smallestUnit: `${smallestUnit}s` });

            // Passing in a string is treated as though { smallestUnit: "<string value>" } was passed in.
            const singularRoundedDurationWithString = duration.round(smallestUnit);
            const pluralRoundedDurationWithString = duration.round(`${smallestUnit}s`);

            expect(singularRoundedDuration.toString()).toBe(durationString);
            expect(singularRoundedDurationWithString.toString()).toBe(durationString);
            expect(pluralRoundedDuration.toString()).toBe(durationString);
            expect(pluralRoundedDurationWithString.toString()).toBe(durationString);
        }
    });

    test("largestUnit option", () => {
        const duration = new Temporal.Duration(0, 0, 0, 21, 7, 10, 100, 200, 300, 400);

        // Using strings is not sufficient here, for example, the nanosecond case will produce "PT1840300.2003004S" which is 1840300 s, 200 ms, 300 us, 400 ns
        const values = [
            ["nanosecond", { nanoseconds: 1840300200300400 }],
            ["microsecond", { microseconds: 1840300200300, nanoseconds: 400 }],
            ["millisecond", { milliseconds: 1840300200, microseconds: 300, nanoseconds: 400 }],
            ["second", { seconds: 1840300, milliseconds: 200, microseconds: 300, nanoseconds: 400 }],
            [
                "minute",
                {
                    minutes: 30671,
                    seconds: 40,
                    milliseconds: 200,
                    microseconds: 300,
                    nanoseconds: 400,
                },
            ],
            [
                "hour",
                {
                    hours: 511,
                    minutes: 11,
                    seconds: 40,
                    milliseconds: 200,
                    microseconds: 300,
                    nanoseconds: 400,
                },
            ],
            [
                "day",
                {
                    days: 21,
                    hours: 7,
                    minutes: 11,
                    seconds: 40,
                    milliseconds: 200,
                    microseconds: 300,
                    nanoseconds: 400,
                },
            ],
        ];

        for (const [largestUnit, durationLike] of values) {
            const singularRoundedDuration = duration.round({ largestUnit });
            const pluralRoundedDuration = duration.round({ largestUnit: `${largestUnit}s` });

            const propertiesToCheck = Object.keys(durationLike);

            for (const property of propertiesToCheck) {
                expect(singularRoundedDuration[property]).toBe(durationLike[property]);
                expect(pluralRoundedDuration[property]).toBe(durationLike[property]);
            }
        }
    });

    test("relative to plain date", () => {
        const duration = new Temporal.Duration(0, 0, 0, 31);

        ["2000-01-01", "2000-01-01T00:00", "2000-01-01T00:00[u-ca=iso8601]"].forEach(relativeTo => {
            const result = duration.round({ largestUnit: "months", relativeTo });
            expect(result.months).toBe(1);
        });
    });

    test("relative to zoned date time", () => {
        const duration = new Temporal.Duration(0, 0, 0, 31);

        [
            "2000-01-01[UTC]",
            "2000-01-01T00:00[UTC]",
            "2000-01-01T00:00+00:00[UTC]",
            "2000-01-01T00:00+00:00[UTC][u-ca=iso8601]",
        ].forEach(relativeTo => {
            const result = duration.round({ largestUnit: "months", relativeTo });
            expect(result.months).toBe(1);
        });
    });

    test("relativeTo falls within second wallclock occurence of DST transition", () => {
        const duration = Temporal.Duration.from({ minutes: -59 });

        const result = duration.round({
            smallestUnit: "days",
            relativeTo: "2025-11-02T01:00:00-08:00[America/Vancouver]",
        });

        expect(result.toString()).toBe("PT0S");
    });

    test("time just short of a whole number of days", () => {
        const duration = new Temporal.Duration(0, 0, 0, 146097, 23, 59, 59, 999, 999, 999);
        const relativeTo = new Temporal.PlainDate(2000, 1, 1);
        const options = { largestUnit: "day", smallestUnit: "microsecond", relativeTo };

        const down = { ...options, roundingMode: "trunc" };
        expect(duration.round(down).toString()).toBe("P146097DT23H59M59.999999S");
        expect(duration.negated().round(down).toString()).toBe("-P146097DT23H59M59.999999S");

        const up = { ...options, roundingMode: "expand" };
        expect(duration.round(up).toString()).toBe("P146098D");
        expect(duration.negated().round(up).toString()).toBe("-P146098D");
    });

    test("leap day rounding", () => {
        const duration = new Temporal.Duration(1, 0, 0, 0, 1);
        const relativeTo = new Temporal.PlainDate(2020, 2, 29);

        const result = duration.round({ smallestUnit: "years", relativeTo });
        expect(result.toString()).toBe("P1Y");
    });

    test("mixed smallest and largest unit", () => {
        const duration = Temporal.Duration.from("P7D");
        const relativeTo = new Temporal.ZonedDateTime(0n, "UTC");

        const result = duration.round({ smallestUnit: "days", largestUnit: "weeks", relativeTo });
        expect(result.toString()).toBe("P1W");
    });

    test("time units next to a day that the time zone skips", () => {
        // Pacific/Apia has no 2011-12-30.
        const relativeTo = Temporal.ZonedDateTime.from("2011-12-31T12:00[Pacific/Apia]");
        const duration = new Temporal.Duration(0, 0, 0, -1, 0, -30);
        const options = { largestUnit: "day", roundingMode: "ceil", relativeTo };

        expect(duration.round({ ...options, smallestUnit: "hour" }).toString()).toBe("-P1D");
        expect(duration.round({ ...options, smallestUnit: "minute" }).toString()).toBe("-P1DT30M");
    });

    test("days next to a daylight saving time transition", () => {
        // America/New_York has no 02:30 on 2026-03-08.
        const relativeTo = Temporal.ZonedDateTime.from("2026-03-09T02:30[America/New_York]");
        const duration = new Temporal.Duration(0, 0, 0, 0, -23, -30);
        expect(duration.round({ smallestUnit: "day", relativeTo }).toString()).toBe("-P1D");

        const weekLater = Temporal.ZonedDateTime.from("2026-03-15T02:30[America/New_York]");
        const weekDuration = new Temporal.Duration(0, 0, 0, 0, -167, -30);
        expect(weekDuration.round({ smallestUnit: "week", relativeTo: weekLater }).toString()).toBe("-P1W");
    });
});

describe("errors", () => {
    test("this value must be a Temporal.Duration object", () => {
        expect(() => {
            Temporal.Duration.prototype.round.call("foo");
        }).toThrowWithMessage(TypeError, "Not an object of type Temporal.Duration");
    });

    test("missing options object", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round();
        }).toThrowWithMessage(TypeError, "Required options object is missing or undefined");
    });

    test("invalid rounding mode", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ smallestUnit: "second", roundingMode: "serenityOS" });
        }).toThrowWithMessage(RangeError, "serenityOS is not a valid value for option roundingMode");
    });

    test("invalid smallest unit", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ smallestUnit: "serenityOS" });
        }).toThrowWithMessage(RangeError, "serenityOS is not a valid value for option smallestUnit");
    });

    test("increment may not be NaN", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ smallestUnit: "second", roundingIncrement: NaN });
        }).toThrowWithMessage(RangeError, "NaN is not a valid value for option roundingIncrement");
    });

    test("increment may smaller than 1 or larger than maximum", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ smallestUnit: "second", roundingIncrement: -1 });
        }).toThrowWithMessage(RangeError, "-1 is not a valid value for option roundingIncrement");
        expect(() => {
            duration.round({ smallestUnit: "second", roundingIncrement: 0 });
        }).toThrowWithMessage(RangeError, "0 is not a valid value for option roundingIncrement");
        expect(() => {
            duration.round({ smallestUnit: "second", roundingIncrement: Infinity });
        }).toThrowWithMessage(RangeError, "Infinity is not a valid value for option roundingIncrement");
    });

    test("must provide one or both of smallestUnit or largestUnit", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({});
        }).toThrowWithMessage(RangeError, "One or both of smallestUnit or largestUnit is required");
    });

    test("relativeTo is required when duration has calendar units", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ largestUnit: "second" });
        }).toThrowWithMessage(RangeError, "Largest unit must not be year");
    });

    test("relativeTo with invalid date", () => {
        const duration = new Temporal.Duration(0, 0, 0, 31);

        expect(() => {
            duration.round({ smallestUnit: "minutes", relativeTo: "-271821-04-19" });
        }).toThrowWithMessage(RangeError, "Invalid ISO date time");
    });

    // Spec Issue: https://github.com/tc39/proposal-temporal/issues/2124
    // Spec Fix: https://github.com/tc39/proposal-temporal/commit/66f7464aaec64d3cd21fb2ec37f6502743b9a730
    test("balancing calendar units with largestUnit set to 'year' and relativeTo unset throws instead of crashing", () => {
        const duration = new Temporal.Duration(1);
        expect(() => {
            duration.round({ largestUnit: "year" });
        }).toThrowWithMessage(RangeError, "Largest unit must not be year");
    });

    test("out of range component", () => {
        const minDuration = new Temporal.Duration(0, 0, 0, 0, 0, 0, Number.MIN_SAFE_INTEGER);
        const maxDuration = new Temporal.Duration(0, 0, 0, 0, 0, 0, Number.MAX_SAFE_INTEGER);
        const relativeTo = new Temporal.PlainDate(2020, 1, 1);

        ["year", "month", "week"].forEach(smallestUnit => {
            expect(() => {
                minDuration.round({ smallestUnit, relativeTo });
            }).toThrowWithMessage(RangeError, "Invalid duration");

            expect(() => {
                maxDuration.round({ smallestUnit, relativeTo });
            }).toThrowWithMessage(RangeError, "Invalid ISO date");
        });
    });

    // FIXME: This should not throw, see https://github.com/tc39/proposal-temporal/issues/3310
    test("days next to a day that the time zone skips", () => {
        // Pacific/Apia has no 2011-12-30.
        const relativeTo = Temporal.ZonedDateTime.from("2012-01-01T12:00[Pacific/Apia]");
        const duration = new Temporal.Duration(0, 0, 0, -1);
        expect(() => {
            duration.round({ smallestUnit: "day", relativeTo });
        }).toThrowWithMessage(RangeError, "Cannot round a duration this close to a time zone transition");
    });
});
