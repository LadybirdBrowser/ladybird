/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dates and times microsyntaxes of HTML, which the input element parses and serializes its value with, and the
//! date arithmetic of the proleptic Gregorian calendar that they need.
//! https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#dates-and-times

use crate::html::microsyntaxes::is_ascii_digit;

pub(crate) const MS_PER_SECOND: f64 = 1000.0;
pub(crate) const MS_PER_MINUTE: f64 = 60_000.0;
pub(crate) const MS_PER_HOUR: f64 = 3_600_000.0;
pub(crate) const MS_PER_DAY: f64 = 86_400_000.0;

/// The largest magnitude of a time value of ECMAScript.
/// https://tc39.es/ecma262/#sec-time-values-and-time-range
pub(crate) const MAX_TIME_VALUE: f64 = 8.64e15;

pub(crate) struct YearAndMonth {
    pub(crate) year: u32,
    pub(crate) month: u32,
}

pub(crate) struct WeekYearAndWeek {
    pub(crate) week_year: u32,
    pub(crate) week: u32,
}

pub(crate) struct YearMonthDay {
    pub(crate) year: u32,
    pub(crate) month: u32,
    pub(crate) day: u32,
}

pub(crate) struct HourMinuteSecond {
    pub(crate) hour: i32,
    pub(crate) minute: i32,
    /// NB: The seconds are kept with the precision of an f32, which decides the milliseconds of a time.
    pub(crate) second: f32,
}

pub(crate) struct DateAndTime {
    pub(crate) date: YearMonthDay,
    pub(crate) time: HourMinuteSecond,
}

const HYPHEN: u16 = b'-' as u16;
const COLON: u16 = b':' as u16;
const FULL_STOP: u16 = b'.' as u16;

/// The value of the ASCII digit `unit`.
fn digit_value(unit: u16) -> u32 {
    u32::from(unit - u16::from(b'0'))
}

/// The value of the two ASCII digits at the start of `units`.
fn two_digit_value(units: &[u16]) -> u32 {
    digit_value(units[0]) * 10 + digit_value(units[1])
}

/// The ASCII digits `digits` as a base-ten integer, or none if it is empty, has another code unit, or overflows.
fn parse_digits<T: TryFrom<u64>>(digits: &[u16]) -> Option<T> {
    if digits.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for &unit in digits {
        if !is_ascii_digit(unit) {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(digit_value(unit)))?;
    }
    T::try_from(value).ok()
}

/// The parts of `units` between the occurrences of `separator`, keeping empty parts.
fn split(units: &[u16], separator: u8) -> impl Iterator<Item = &[u16]> {
    units.split(move |&unit| unit == u16::from(separator))
}

pub(crate) fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The number of days in the month `month`, from 1, of the year `year`.
pub(crate) fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The number of days from 1970-01-01 to the date `year`-`month`-`day`, with `month` and `day` from 1, in the proleptic
/// Gregorian calendar.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month = i64::from(month);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, the month from 1, and the day from 1 of the date `days` days after 1970-01-01, in the proleptic Gregorian
/// calendar.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The day of the week of the date `year`-`month`-`day`, 0 for Sunday.
pub(crate) fn day_of_week(year: i64, month: u32, day: u32) -> u32 {
    (days_from_civil(year, month, day) + 4).rem_euclid(7) as u32
}

/// The number of ISO 8601 weeks in the year `year`.
pub(crate) fn iso8601_weeks_in_year(year: i64) -> u32 {
    if day_of_week(year, 12, 31) == 4 || day_of_week(year - 1, 12, 31) == 3 {
        53
    } else {
        52
    }
}

/// The number of days from 1970-01-01 to the Monday of the ISO 8601 week `week` of the week-year `week_year`.
pub(crate) fn days_from_iso8601_week(week_year: u32, week: u32) -> i64 {
    let week_year = i64::from(week_year);
    let day_of_week_january_4th = i64::from((day_of_week(week_year, 1, 4) + 6) % 7);
    days_from_civil(week_year, 1, 4) - day_of_week_january_4th + (i64::from(week) - 1) * 7
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#week-number-of-the-last-day
pub(crate) fn week_number_of_the_last_day(year: u64) -> u32 {
    // https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#weeks
    // NOTE: A year is considered to have 53 weeks if either of the following conditions are satisfied:
    // - January 1 of that year is a Thursday.
    // - January 1 of that year is a Wednesday and the year is divisible by 400, or divisible by 4, but not 100.

    // NB: Gauss's algorithm for determining the day of the week with D = 1, and M = 0
    //     https://en.wikipedia.org/wiki/Determination_of_the_day_of_the_week#Gauss's_algorithm
    let previous = year.wrapping_sub(1);
    let day_of_week = (1 + 5 * (previous % 4) + 4 * (previous % 100) + 6 * (previous % 400)) % 7;

    if day_of_week == 4
        || (day_of_week == 3 && (year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100))))
    {
        return 53;
    }
    52
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-week-string
pub(crate) fn is_valid_week_string(value: &[u16]) -> bool {
    // A string is a valid week string representing a week-year year and week week if it consists of the following
    // components in the given order:

    // 1. Four or more ASCII digits, representing year, where year > 0
    // 2. A U+002D HYPHEN-MINUS character (-)
    // 3. A U+0057 LATIN CAPITAL LETTER W character (W)
    // 4. Two ASCII digits, representing the week week, in the range 1 ≤ week ≤ maxweek, where maxweek is the week number
    //    of the last day of week-year year
    let mut parts = split(value, b'-');
    let (Some(year_part), Some(week_part), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if year_part.len() < 4 || week_part.len() != 3 {
        return false;
    }
    let Some(year) = parse_digits::<u64>(year_part).filter(|&year| year != 0) else {
        return false;
    };
    if week_part[0] != u16::from(b'W') || !is_ascii_digit(week_part[1]) || !is_ascii_digit(week_part[2]) {
        return false;
    }
    let week = two_digit_value(&week_part[1..]);
    week >= 1 && week <= week_number_of_the_last_day(year)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-month-string
pub(crate) fn is_valid_month_string(value: &[u16]) -> bool {
    // A string is a valid month string representing a year year and month month if it consists of the following
    // components in the given order:

    // 1. Four or more ASCII digits, representing year, where year > 0
    // 2. A U+002D HYPHEN-MINUS character (-)
    // 3. Two ASCII digits, representing the month month, in the range 1 ≤ month ≤ 12
    let mut parts = split(value, b'-');
    let (Some(year_part), Some(month_part), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if year_part.len() < 4 || month_part.len() != 2 {
        return false;
    }
    if parse_digits::<u64>(year_part).is_none_or(|year| year == 0) {
        return false;
    }
    if !is_ascii_digit(month_part[0]) || !is_ascii_digit(month_part[1]) {
        return false;
    }
    let month = two_digit_value(month_part);
    (1..=12).contains(&month)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-date-string
pub(crate) fn is_valid_date_string(value: &[u16]) -> bool {
    // A string is a valid date string representing a year year, month month, and day day if it consists of the
    // following components in the given order:

    // 1. A valid month string, representing year and month
    // 2. A U+002D HYPHEN-MINUS character (-)
    // 3. Two ASCII digits, representing day, in the range 1 ≤ day ≤ maxday where maxday is the number of days in the
    //    month month and year year
    let mut parts = split(value, b'-');
    let (Some(year_part), Some(month_part), Some(day_part), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if !is_valid_month_string(&value[..year_part.len() + 1 + month_part.len()]) {
        return false;
    }
    if day_part.len() != 2 || !is_ascii_digit(day_part[0]) || !is_ascii_digit(day_part[1]) {
        return false;
    }
    let year = year_part.iter().fold(0_i64, |year, &unit| {
        year.wrapping_mul(10).wrapping_add(i64::from(digit_value(unit)))
    });
    let month = two_digit_value(month_part);
    let day = two_digit_value(day_part);
    day >= 1 && day <= days_in_month(year, month)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-local-date-and-time-string
pub(crate) fn is_valid_local_date_and_time_string(value: &[u16]) -> bool {
    for separator in *b"T " {
        let mut parts = split(value, separator);
        if let (Some(date), Some(time), None) = (parts.next(), parts.next(), parts.next()) {
            return is_valid_date_string(date) && is_valid_time_string(time);
        }
    }
    false
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-normalised-local-date-and-time-string
///
/// `value` must be a valid local date and time string.
pub(crate) fn normalize_local_date_and_time_string(value: &[u16]) -> Vec<u16> {
    // A string is a valid normalized local date and time string representing a date and time if it consists of the
    // following components in the given order:

    // 1. A valid date string representing the date
    // 2. A U+0054 LATIN CAPITAL LETTER T character (T)
    // 3. A valid time string representing the time, expressed as the shortest possible string for the given time (e.g.
    //    omitting the seconds component entirely if the given time is zero seconds past the minute)
    let separator = value
        .iter()
        .position(|&unit| unit == u16::from(b'T') || unit == u16::from(b' '))
        .expect("a valid local date and time string has a separator");
    let (date, time) = (&value[..separator], &value[separator + 1..]);

    let mut normalized_length = time.len();
    while normalized_length > 9 {
        if time[normalized_length - 1] != u16::from(b'0') {
            break;
        }
        normalized_length -= 1;
    }
    if normalized_length <= 9 && normalized_length > 5 {
        let ends_with_zero_seconds = time[5..8] == [COLON, u16::from(b'0'), u16::from(b'0')];
        normalized_length = if ends_with_zero_seconds { 5 } else { 8 };
    }

    let mut result = Vec::with_capacity(date.len() + 1 + normalized_length);
    result.extend_from_slice(date);
    result.push(u16::from(b'T'));
    result.extend_from_slice(&time[..normalized_length]);
    result
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-time-string
pub(crate) fn is_valid_time_string(value: &[u16]) -> bool {
    // A string is a valid time string representing an hour hour, a minute minute, and a second second if it consists
    // of the following components in the given order:

    // 1. Two ASCII digits, representing hour, in the range 0 ≤ hour ≤ 23
    // 2. A U+003A COLON character (:)
    // 3. Two ASCII digits, representing minute, in the range 0 ≤ minute ≤ 59
    // 4. If second is nonzero, or optionally if second is zero:
    //     1. A U+003A COLON character (:)
    //     2. Two ASCII digits, representing the integer part of second, in the range 0 ≤ s ≤ 59
    //     3. If second is not an integer, or optionally if second is an integer:
    //         1. A U+002E FULL STOP character (.)
    //         2. One, two, or three ASCII digits, representing the fractional part of second
    let parts: smallvec::SmallVec<[&[u16]; 3]> = split(value, b':').take(4).collect();
    if parts.len() != 2 && parts.len() != 3 {
        return false;
    }
    let is_two_digits = |part: &[u16]| part.len() == 2 && is_ascii_digit(part[0]) && is_ascii_digit(part[1]);
    if !is_two_digits(parts[0]) || two_digit_value(parts[0]) > 23 {
        return false;
    }
    if !is_two_digits(parts[1]) || two_digit_value(parts[1]) > 59 {
        return false;
    }
    if let Some(&seconds) = parts.get(2) {
        if seconds.len() < 2 || !is_ascii_digit(seconds[0]) || !is_ascii_digit(seconds[1]) {
            return false;
        }
        if two_digit_value(seconds) > 59 {
            return false;
        }
        if seconds.len() > 2 {
            let mut fractional = split(seconds, b'.');
            let (Some(_), Some(fraction), None) = (fractional.next(), fractional.next(), fractional.next()) else {
                return false;
            };
            if fraction.is_empty() || fraction.len() > 3 || !fraction.iter().all(|&unit| is_ascii_digit(unit)) {
                return false;
            }
        }
    }
    true
}

/// A position in a string being parsed.
struct Lexer<'a> {
    input: &'a [u16],
    position: usize,
}

impl<'a> Lexer<'a> {
    fn new(input: &'a [u16]) -> Self {
        Self { input, position: 0 }
    }

    fn is_eof(&self) -> bool {
        self.position >= self.input.len()
    }

    fn peek(&self, offset: usize) -> u16 {
        self.input.get(self.position + offset).copied().unwrap_or(0)
    }

    fn consume_while(&mut self, predicate: impl Fn(u16) -> bool) -> &'a [u16] {
        let start = self.position;
        while !self.is_eof() && predicate(self.input[self.position]) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    fn consume_specific(&mut self, unit: u16) -> bool {
        if self.is_eof() || self.input[self.position] != unit {
            return false;
        }
        self.position += 1;
        true
    }
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-month-component
fn parse_a_month_component(input: &mut Lexer<'_>) -> Option<YearAndMonth> {
    // 1. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not at least four characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let year be that number.
    let year_string = input.consume_while(is_ascii_digit);
    if year_string.len() < 4 {
        return None;
    }
    let year = parse_digits::<u32>(year_string)?;

    // 2. If year is not a number greater than zero, then fail.
    if year < 1 {
        return None;
    }

    // 3. If position is beyond the end of input or if the character at position is not a U+002D HYPHEN-MINUS
    //    character, then fail. Otherwise, move position forwards one character.
    if !input.consume_specific(HYPHEN) {
        return None;
    }

    // 4. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not exactly two characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let month be that number.
    let month_string = input.consume_while(is_ascii_digit);
    if month_string.len() != 2 {
        return None;
    }
    let month = two_digit_value(month_string);

    // 5. If month is not a number in the range 1 ≤ month ≤ 12, then fail.
    if !(1..=12).contains(&month) {
        return None;
    }

    // 6. Return year and month.
    Some(YearAndMonth { year, month })
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-month-string
pub(crate) fn parse_a_month_string(input: &[u16]) -> Option<YearAndMonth> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut input = Lexer::new(input);

    // 3. Parse a month component to obtain year and month. If this returns nothing, then fail.
    let year_and_month = parse_a_month_component(&mut input)?;

    // 4. If position is not beyond the end of input, then fail.
    if !input.is_eof() {
        return None;
    }

    // 5. Return year and month.
    Some(year_and_month)
}

/// The number of months from January 1970 to the month `year_and_month`.
pub(crate) fn number_of_months_since_unix_epoch(year_and_month: &YearAndMonth) -> i32 {
    (year_and_month.year.wrapping_sub(1970) as i32)
        .wrapping_mul(12)
        .wrapping_add(year_and_month.month as i32 - 1)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-week-string
pub(crate) fn parse_a_week_string(input: &[u16]) -> Option<WeekYearAndWeek> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut input = Lexer::new(input);

    // 3. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not at least four characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let year be that number.
    let year_string = input.consume_while(is_ascii_digit);
    if year_string.len() < 4 {
        return None;
    }
    let year = parse_digits::<u32>(year_string)?;

    // 4. If year is not a number greater than zero, then fail.
    if year < 1 {
        return None;
    }

    // 5. If position is beyond the end of input or if the character at position is not a U+002D HYPHEN-MINUS
    //    character, then fail. Otherwise, move position forwards one character.
    if !input.consume_specific(HYPHEN) {
        return None;
    }

    // 6. If position is beyond the end of input or if the character at position is not a U+0057 LATIN CAPITAL LETTER W
    //    character (W), then fail. Otherwise, move position forwards one character.
    if !input.consume_specific(u16::from(b'W')) {
        return None;
    }

    // 7. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not exactly two characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let week be that number.
    let week_string = input.consume_while(is_ascii_digit);
    if week_string.len() != 2 {
        return None;
    }
    let week = two_digit_value(week_string);

    // 8. Let maxweek be the week number of the last day of year year.
    let maxweek = week_number_of_the_last_day(u64::from(year));

    // 9. If week is not a number in the range 1 ≤ week ≤ maxweek, then fail.
    if week < 1 || week > maxweek {
        return None;
    }

    // 10. If position is not beyond the end of input, then fail.
    if !input.is_eof() {
        return None;
    }

    // 11. Return the week-year number year and the week number week.
    Some(WeekYearAndWeek { week_year: year, week })
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-date-component
fn parse_a_date_component(input: &mut Lexer<'_>) -> Option<YearMonthDay> {
    // 1. Parse a month component to obtain year and month. If this returns nothing, then fail.
    let month_component = parse_a_month_component(input)?;

    // 2. Let maxday be the number of days in month month of year year.
    let maxday = days_in_month(i64::from(month_component.year), month_component.month);

    // 3. If position is beyond the end of input or if the character at position is not a U+002D HYPHEN-MINUS
    //    character, then fail. Otherwise, move position forwards one character.
    if !input.consume_specific(HYPHEN) {
        return None;
    }

    // 4. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not exactly two characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let day be that number.
    let day_string = input.consume_while(is_ascii_digit);
    if day_string.len() != 2 {
        return None;
    }
    let day = two_digit_value(day_string);

    // 5. If day is not a number in the range 1 ≤ day ≤ maxday, then fail.
    if day < 1 || day > maxday {
        return None;
    }

    // 6. Return year, month, and day.
    Some(YearMonthDay {
        year: month_component.year,
        month: month_component.month,
        day,
    })
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-date-string
pub(crate) fn parse_a_date_string(input: &[u16]) -> Option<YearMonthDay> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut input = Lexer::new(input);

    // 3. Parse a date component to obtain year, month, and day. If this returns nothing, then fail.
    let year_month_day = parse_a_date_component(&mut input)?;

    // 4. If position is not beyond the end of input, then fail.
    if !input.is_eof() {
        return None;
    }

    // 5. Let date be the date with year year, month month, and day day.
    // 6. Return date.
    Some(year_month_day)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-time-component
fn parse_a_time_component(input: &mut Lexer<'_>) -> Option<HourMinuteSecond> {
    // 1. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not exactly two characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let hour be that number.
    let hour_string = input.consume_while(is_ascii_digit);
    if hour_string.len() != 2 {
        return None;
    }
    let hour = two_digit_value(hour_string) as i32;

    // 2. If hour is not a number in the range 0 ≤ hour ≤ 23, then fail.
    if !(0..=23).contains(&hour) {
        return None;
    }

    // 3. If position is beyond the end of input or if the character at position is not a U+003A COLON character, then
    //    fail. Otherwise, move position forwards one character.
    if !input.consume_specific(COLON) {
        return None;
    }

    // 4. Collect a sequence of code points that are ASCII digits from input given position. If the collected sequence
    //    is not exactly two characters long, then fail. Otherwise, interpret the resulting sequence as a base-ten
    //    integer. Let minute be that number.
    let minute_string = input.consume_while(is_ascii_digit);
    if minute_string.len() != 2 {
        return None;
    }
    let minute = two_digit_value(minute_string) as i32;

    // 5. If minute is not a number in the range 0 ≤ minute ≤ 59, then fail.
    // FIXME: This checks the hour instead of the minute.
    if minute < 0 || hour > 59 {
        return None;
    }

    // 6. Let second be 0.
    let mut second = 0.0_f32;

    // 7. If position is not beyond the end of input and the character at position is U+003A (:), then:
    if input.consume_specific(COLON) {
        // 1. Advance position to the next character in input.
        // 2. If position is beyond the end of input, or at the last character in input, or if the next two characters
        //    in input starting at position are not both ASCII digits, then fail.
        // FIXME: This fails only if neither of the next two characters is an ASCII digit.
        if input.is_eof()
            || input.input.len() - input.position == 1
            || (!is_ascii_digit(input.peek(0)) && !is_ascii_digit(input.peek(1)))
        {
            return None;
        }

        // 3. Collect a sequence of code points that are either ASCII digits or U+002E FULL STOP characters from input
        //    given position.
        let second_string = input.consume_while(|unit| is_ascii_digit(unit) || unit == FULL_STOP);
        // If the collected sequence is three characters long, or if it is longer than three characters long and the
        // third character is not a U+002E FULL STOP character, or if it has more than one U+002E FULL STOP character,
        // then fail.
        if second_string.len() == 3 {
            return None;
        }
        if second_string.len() > 3 && second_string[2] != FULL_STOP {
            return None;
        }
        if second_string.iter().filter(|&&unit| unit == FULL_STOP).count() > 1 {
            return None;
        }
        // Otherwise, interpret the resulting sequence as a base-ten number (possibly with a fractional part). Set
        // second to that number.
        let ascii: smallvec::SmallVec<[u8; 16]> = second_string.iter().map(|&unit| unit as u8).collect();
        // SAFETY: Every byte is an ASCII digit or a full stop.
        second = unsafe { core::str::from_utf8_unchecked(&ascii) }.parse().ok()?;

        // 4. If second is not a number in the range 0 ≤ second < 60, then fail.
        if !(0.0..60.0).contains(&second) {
            return None;
        }
    }

    // 8. Return hour, minute, and second.
    Some(HourMinuteSecond { hour, minute, second })
}

/// The milliseconds of the time `time`.
fn milliseconds_of(time: &HourMinuteSecond) -> i32 {
    ((time.second * 1000.0) as i32) % 1000
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-time-string
///
/// The time as the number of milliseconds from midnight, which MakeTime() works out from its parts.
pub(crate) fn parse_a_time_string(input: &[u16]) -> Option<f64> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut input = Lexer::new(input);

    // 3. Parse a time component to obtain hour, minute, and second. If this returns nothing, then fail.
    let time = parse_a_time_component(&mut input)?;

    // 4. If position is not beyond the end of input, then fail.
    if !input.is_eof() {
        return None;
    }

    // 5. Let time be the time with hour hour, minute minute, and second second.
    // 6. Return time.
    // NB: This is MakeTime(hour, minute, second, milliseconds) of ECMAScript, with integral parts.
    Some(
        f64::from(time.hour) * MS_PER_HOUR
            + f64::from(time.minute) * MS_PER_MINUTE
            + f64::from(time.second).trunc() * MS_PER_SECOND
            + f64::from(milliseconds_of(&time)),
    )
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#parse-a-local-date-and-time-string
pub(crate) fn parse_a_local_date_and_time_string(input: &[u16]) -> Option<DateAndTime> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut input = Lexer::new(input);

    // 3. Parse a date component to obtain year, month, and day. If this returns nothing, then fail.
    let date = parse_a_date_component(&mut input)?;

    // 4. If position is beyond the end of input or if the character at position is neither a U+0054 LATIN CAPITAL
    //    LETTER T character (T) nor a U+0020 SPACE character, then fail. Otherwise, move position forwards one
    //    character.
    if !input.consume_specific(u16::from(b'T')) && !input.consume_specific(u16::from(b' ')) {
        return None;
    }

    // 5. Parse a time component to obtain hour, minute, and second. If this returns nothing, then fail.
    let time = parse_a_time_component(&mut input)?;

    // 6. If position is not beyond the end of input, then fail.
    if !input.is_eof() {
        return None;
    }

    // 7. Let date be the date with year year, month month, and day day.
    // 8. Let time be the time with hour hour, minute minute, and second second.
    // 9. Return date and time.
    Some(DateAndTime { date, time })
}

/// The number of milliseconds from midnight UTC on 1970-01-01 to the date and time `date_and_time`, with its seconds
/// truncated to whole seconds and its milliseconds added.
pub(crate) fn milliseconds_since_epoch(date_and_time: &DateAndTime) -> f64 {
    let date = &date_and_time.date;
    let time = &date_and_time.time;
    // NB: The total is worked out as an integer and rounded to a double once, as a sum of doubles would round after
    //     each part for the dates of years far from 1970.
    let days = i128::from(days_from_civil(i64::from(date.year), date.month, date.day));
    let milliseconds = days * 86_400_000
        + i128::from(time.hour) * 3_600_000
        + i128::from(time.minute) * 60_000
        + i128::from(time.second as u8) * 1_000
        + i128::from(milliseconds_of(time));
    milliseconds as f64
}
