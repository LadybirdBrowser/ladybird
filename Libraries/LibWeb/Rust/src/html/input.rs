/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The numbers, dates and times of the input element: the algorithms that convert its value between strings, numbers
//! and dates, its minimum, maximum and allowed value step, the valueAsNumber and valueAsDate attributes, the stepUp()
//! and stepDown() methods, the value sanitization algorithm, and the constraints on its range and step.
//! https://html.spec.whatwg.org/multipage/input.html

use crate::dom::entry_node::EntryNode;
use std::fmt::Write;

use crate::dom::dispatch::PlatformInputEvent;
use crate::dom::dispatch::create_beforeinput_event;
use crate::dom::dispatch::fire_user_input_event;
use crate::dom::document::is_fully_active;
use crate::dom::element::as_element;
use crate::dom::element_core::INPUT_TYPE_STATE_COLOR;
use crate::dom::element_core::INPUT_TYPE_STATE_DATE;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_MONTH;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::element_core::INPUT_TYPE_STATE_WEEK;
use crate::dom::node_ref::NodeRef;
use crate::editing::algorithms::string;
use crate::html::color_well;
use crate::html::date_time_fields;
use crate::html::dates;
use crate::html::dates::MAX_TIME_VALUE;
use crate::html::dates::MS_PER_DAY;
use crate::html::dates::MS_PER_HOUR;
use crate::html::dates::MS_PER_MINUTE;
use crate::html::dates::MS_PER_SECOND;
use crate::html::form_controls::non_negative_attribute;
use crate::html::input_state;
use crate::html::input_state::INPUT_FACT_MULTIPLE_APPLIES;
use crate::html::input_state::INPUT_FACT_PATTERN_APPLIES;
use crate::html::input_state::facts;
use crate::html::input_state::is_mutable;
use crate::html::input_state::type_state;
use crate::html::key_input::InputType;
use crate::html::key_input::TargetRange;
use crate::html::microsyntaxes::CodeUnits;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::is_valid_floating_point_number;
use crate::html::microsyntaxes::parse_non_negative_integer;
use crate::html::microsyntaxes::parse_numeric_input_attribute;
use crate::html::microsyntaxes::parse_valid_floating_point_number;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::html::text_control;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;
use ak::float_format::format_f64;
use ak::time::civil_from_days;
use ak::time::days_since_epoch;
use ak::time::is_leap_year;
use ak::time::iso8061_weeks_in_year;
use libregex_compiler::ast::Flags;
use libregex_rust::regex::Regex;
use libregex_rust::vm::VmResult;
use liburl_rust::{BasicParseOptions, basic_parse};
use libwebcommon_rust::infra::strings::strip_leading_and_trailing_ascii_whitespace;

/// The value of the attribute of `input` whose name is `name`, as code units, if it has one.
fn attribute_units(main_thread: &MainThread<'_>, input: NodeRef, name: usize) -> Option<CodeUnits> {
    let element = as_element(main_thread, input);
    attribute(element, name).map(|value| code_units(value.units()))
}

fn input_has_attribute(main_thread: &MainThread<'_>, input: NodeRef, name: usize) -> bool {
    let element = as_element(main_thread, input);
    has_attribute(element, name)
}

/// The value of `input`, an input element in a state whose value IDL attribute is in mode value.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#concept-fe-value
fn value(input: NodeRef) -> ak::Utf16String {
    text_control_core(&input).value()
}

/// `value` with the minimum number of digits `width`, as AK formats an integer with "{:0N}": the sign does not count
/// towards the width.
fn push_zero_padded(output: &mut String, value: i64, width: usize) {
    if value < 0 {
        output.push('-');
    }
    let _ = write!(output, "{:0width$}", value.unsigned_abs());
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:dom-input-valueasdate-3
fn value_as_date_applies(type_state: u8) -> bool {
    matches!(
        type_state,
        INPUT_TYPE_STATE_DATE | INPUT_TYPE_STATE_MONTH | INPUT_TYPE_STATE_WEEK | INPUT_TYPE_STATE_TIME
    )
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:dom-input-valueasnumber-3
pub(crate) fn value_as_number_applies(type_state: u8) -> bool {
    matches!(
        type_state,
        INPUT_TYPE_STATE_DATE
            | INPUT_TYPE_STATE_MONTH
            | INPUT_TYPE_STATE_WEEK
            | INPUT_TYPE_STATE_TIME
            | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME
            | INPUT_TYPE_STATE_NUMBER
            | INPUT_TYPE_STATE_RANGE
    )
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:attr-input-step-3
fn step_applies(type_state: u8) -> bool {
    value_as_number_applies(type_state)
}

/// https://html.spec.whatwg.org/multipage/input.html#the-input-element:dom-input-stepup-3
fn step_up_or_down_applies(type_state: u8) -> bool {
    value_as_number_applies(type_state)
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-string-number
pub(crate) fn convert_string_to_number(type_state: u8, input: &[u16]) -> Option<f64> {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number):concept-input-value-string-number
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-value-string-number
        // INTEROP: Require a complete number, but allow a decimal point immediately before an
        //          exponent as the HTML number parser, Chromium and WebKit do.
        INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE => parse_numeric_input_attribute(input),
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-value-string-number
        INPUT_TYPE_STATE_MONTH => {
            // The algorithm to convert a string to a number, given a string input, is as follows: If parsing a month
            // from input results in an error, then return an error; otherwise, return the number of months between
            // January 1970 and the parsed month.
            let year_and_month = dates::parse_a_month_string(input)?;
            Some(f64::from(dates::number_of_months_since_unix_epoch(&year_and_month)))
        }
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):concept-input-value-string-number
        INPUT_TYPE_STATE_WEEK => {
            // The algorithm to convert a string to a number, given a string input, is as follows: If parsing a week
            // string from input results in an error, then return an error; otherwise, return the number of
            // milliseconds elapsed from midnight UTC on the morning of 1970-01-01 (the time represented by the value
            // "1970-01-01T00:00:00.0Z") to midnight UTC on the morning of the Monday of the parsed week, ignoring leap
            // seconds.
            let week = dates::parse_a_week_string(input)?;
            Some(dates::days_from_iso8601_week(week.week_year, week.week) as f64 * MS_PER_DAY)
        }
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-value-number-string
        INPUT_TYPE_STATE_DATE => {
            // The algorithm to convert a string to a number, given a string input, is as follows: If parsing a date
            // from input results in an error, then return an error; otherwise, return the number of milliseconds
            // elapsed from midnight UTC on the morning of 1970-01-01 (the time represented by the value
            // "1970-01-01T00:00:00.0Z") to midnight UTC on the morning of the parsed date, ignoring leap seconds.
            let date = dates::parse_a_date_string(input)?;
            Some(days_since_epoch(i64::from(date.year), date.month, i64::from(date.day)) as f64 * MS_PER_DAY)
        }
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-value-string-number
        INPUT_TYPE_STATE_TIME => {
            // The algorithm to convert a string to a number, given a string input, is as follows: If parsing a time
            // from input results in an error, then return an error; otherwise, return the number of milliseconds
            // elapsed from midnight to the parsed time on a day with no time changes.
            dates::parse_a_time_string(input)
        }
        // https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type=datetime-local):parse-a-local-date-and-time-string-2
        INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => {
            // The algorithm to convert a string to a number, given a string input, is as follows: If parsing a date
            // and time from input results in an error, then return an error; otherwise, return the number of
            // milliseconds elapsed from midnight on the morning of 1970-01-01 (the time represented by the value
            // "1970-01-01T00:00:00.0") to the parsed local date and time, ignoring leap seconds.
            let date_and_time = dates::parse_a_local_date_and_time_string(input)?;
            Some(dates::milliseconds_since_epoch(&date_and_time))
        }
        _ => None,
    }
}

/// The year, month from 1 and day from 1 of the time value `time`, as YearFromTime(), MonthFromTime() and
/// DateFromTime() of ECMAScript give them.
fn date_of_time_value(time: f64) -> (i64, u32, u32) {
    let (year, month, day) = civil_from_days((time / MS_PER_DAY).floor() as i64);
    (year, u32::from(month), u32::from(day))
}

/// The date of the time `input`, a number of milliseconds since the epoch, as a valid date string or a valid month
/// string, with `include_day`.
fn format_date(input: f64, include_day: bool) -> String {
    // NB: The milliseconds are truncated to an integer before the date is worked out.
    let milliseconds = input as i64;
    let (year, month, day) = civil_from_days(milliseconds.div_euclid(86_400_000));
    let mut output = String::new();
    let _ = write!(output, "{year}-{month:02}");
    if include_day {
        let _ = write!(output, "-{day:02}");
    }
    output
}

/// https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-value-number-string
fn convert_number_to_month_string(input: f64) -> String {
    // The algorithm to convert a number to a string, given a number input, is as follows: Return a valid month string
    // that represents the month that has input months between it and January 1970.
    let months = input.rem_euclid(12.0);
    let year = 1970.0 + (input - months) / 12.0;

    let mut output = String::new();
    push_zero_padded(&mut output, i64::from(year as i32), 4);
    let _ = write!(output, "-{:02}", i64::from(months as i32) + 1);
    output
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-number-string
fn convert_number_to_week_string(input: f64) -> String {
    // The algorithm to convert a number to a string, given a number input, is as follows: Return a valid week string
    // that represents the week that, in UTC, is current input milliseconds after midnight UTC on the morning of
    // 1970-01-01 (the time represented by the value "1970-01-01T00:00:00.0Z").

    // AD-HOC: Values outside the valid ECMSScript time value range cannot produce valid date strings.
    if !input.is_finite() || input.abs() > MAX_TIME_VALUE {
        return String::new();
    }

    let (mut year, month, day) = date_of_time_value(input);

    const NORMAL_YEAR_DAYS: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    const LEAP_YEAR_DAYS: [u32; 12] = [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335];

    let month_index = month as usize - 1;
    let ordinal_day = if is_leap_year(year) {
        LEAP_YEAR_DAYS[month_index]
    } else {
        NORMAL_YEAR_DAYS[month_index]
    } + day;

    // NB: This takes the day of the week to always be Monday.
    let mut week = (10 + ordinal_day - 1) / 7;
    if week > iso8061_weeks_in_year(year) {
        year += 1;
        week = 1;
    }

    let mut output = String::new();
    push_zero_padded(&mut output, year, 4);
    let _ = write!(output, "-W{week:02}");
    output
}

/// https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-value-number-string
fn convert_number_to_date_string(input: f64) -> String {
    // The algorithm to convert a number to a string, given a number input, is as follows: Return a valid date string
    // that represents the date that, in UTC, is current input milliseconds after midnight UTC on the morning of
    // 1970-01-01 (the time represented by the value "1970-01-01T00:00:00.0Z").
    format_date(input, true)
}

/// https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-value-number-string
fn convert_number_to_time_string(input: f64) -> String {
    // The algorithm to convert a number to a string, given a number input, is as follows: Return a valid time string
    // that represents the time that is input milliseconds after midnight on a day with no time changes.

    // NB: The time of day is worked out with fmod() rather than with the helpers of ECMAScript, which lose sub-day
    //     precision when |input| is much larger than 2^53.
    let mut time_of_day = input % MS_PER_DAY;
    if time_of_day < 0.0 {
        time_of_day += MS_PER_DAY;
    }

    let hours = (time_of_day / MS_PER_HOUR) as u32;
    let minutes = ((time_of_day % MS_PER_HOUR) / MS_PER_MINUTE) as u32;
    let seconds = ((time_of_day % MS_PER_MINUTE) / MS_PER_SECOND) as u32;
    let milliseconds = (time_of_day % MS_PER_SECOND) as u32;

    if milliseconds > 0 {
        return format!("{hours:02}:{minutes:02}:{seconds:02}.{milliseconds:03}");
    }
    if seconds > 0 {
        return format!("{hours:02}:{minutes:02}:{seconds:02}");
    }
    format!("{hours:02}:{minutes:02}")
}

/// https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type=datetime-local):concept-input-value-number-string
fn convert_number_to_local_date_and_time_string(input: f64) -> String {
    // The algorithm to convert a number to a string, given a number input, is as follows: Return a valid normalized
    // local date and time string that represents the date and time that is input milliseconds after midnight on the
    // morning of 1970-01-01 (the time represented by the value "1970-01-01T00:00:00.0").

    // AD-HOC: Values outside the valid ECMSScript time value range cannot produce valid date strings.
    if !input.is_finite() || input.abs() > MAX_TIME_VALUE {
        return String::new();
    }

    let (year, month, day) = date_of_time_value(input);
    let hour = (input / MS_PER_HOUR).floor().rem_euclid(24.0) as u32;
    let minutes = (input / MS_PER_MINUTE).floor().rem_euclid(60.0) as u32;
    let seconds = (input / MS_PER_SECOND).floor().rem_euclid(60.0) as u32;
    let milliseconds = input.rem_euclid(MS_PER_SECOND) as u32;

    let mut output = String::new();
    push_zero_padded(&mut output, year, 4);
    let _ = write!(output, "-{month:02}-{day:02}T{hour:02}:{minutes:02}");
    if milliseconds > 0 {
        let _ = write!(output, ":{seconds:02}.{milliseconds:03}");
        let trimmed_length = output.trim_end_matches('0').len();
        output.truncate(trimmed_length);
    } else if seconds > 0 {
        let _ = write!(output, ":{seconds:02}");
    }
    output
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-number-string
pub(crate) fn convert_number_to_string(type_state: u8, input: f64) -> String {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number):concept-input-value-number-string
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-value-number-string
        INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE => format_f64(input),
        INPUT_TYPE_STATE_MONTH => convert_number_to_month_string(input),
        INPUT_TYPE_STATE_WEEK => convert_number_to_week_string(input),
        INPUT_TYPE_STATE_DATE => convert_number_to_date_string(input),
        INPUT_TYPE_STATE_TIME => convert_number_to_time_string(input),
        INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => convert_number_to_local_date_and_time_string(input),
        _ => String::new(),
    }
}

/// MakeDate(MakeDay(year, month, date), 0) of ECMAScript, for a year from a valid date or month string, a month from
/// 0 and a day of that month.
/// https://tc39.es/ecma262/#sec-makeday
fn make_date_of_day(year: u32, month: u32, day: u32) -> f64 {
    // NB: MakeDay() returns NaN for a year beyond the range of the time values of ECMAScript implementations.
    if i32::try_from(year).is_err() {
        return f64::NAN;
    }
    days_since_epoch(i64::from(year), month + 1, i64::from(day)) as f64 * MS_PER_DAY
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-string-date
///
/// The time value of the Date object, or none where the algorithm returns an error.
fn convert_string_to_date(type_state: u8, input: &[u16]) -> Option<f64> {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-value-string-date
        INPUT_TYPE_STATE_DATE => {
            // If parsing a date from input results in an error, then return an error;
            let date = dates::parse_a_date_string(input)?;

            // otherwise, return a new Date object representing midnight UTC on the morning of the parsed date.
            Some(make_date_of_day(date.year, date.month - 1, date.day))
        }
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-value-string-date
        INPUT_TYPE_STATE_MONTH => {
            // If parsing a month from input results in an error, then return an error;
            let year_and_month = dates::parse_a_month_string(input)?;

            // otherwise, return a new Date object representing midnight UTC on the morning of the first day of the
            // parsed month.
            Some(make_date_of_day(year_and_month.year, year_and_month.month - 1, 1))
        }
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):concept-input-value-string-date
        INPUT_TYPE_STATE_WEEK => {
            // If parsing a week from input results in an error, then return an error;
            let week = dates::parse_a_week_string(input)?;

            // otherwise, return a new Date object representing midnight UTC on the morning of the Monday of the parsed
            // week.
            Some(dates::days_from_iso8601_week(week.week_year, week.week) as f64 * MS_PER_DAY)
        }
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-value-string-date
        INPUT_TYPE_STATE_TIME => {
            // If parsing a time from input results in an error, then return an error;
            // otherwise, return a new Date object representing the parsed time in UTC on 1970-01-01.
            dates::parse_a_time_string(input)
        }
        _ => None,
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-value-date-string
fn convert_date_to_string(type_state: u8, input: f64) -> String {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-value-date-string
        // Return a valid date string that represents the date current at the time represented by input in the UTC
        // time zone.
        INPUT_TYPE_STATE_DATE => format_date(input, true),
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-value-date-string
        // Return a valid month string that represents the month current at the time represented by input in the UTC
        // time zone.
        INPUT_TYPE_STATE_MONTH => format_date(input, false),
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):concept-input-value-date-string
        // Return a valid week string that represents the week current at the time represented by input in the UTC
        // time zone.
        INPUT_TYPE_STATE_WEEK => convert_number_to_week_string(input),
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-value-string-date
        // Return a valid time string that represents the UTC time component that is represented by input.
        INPUT_TYPE_STATE_TIME => convert_number_to_time_string(input),
        _ => String::new(),
    }
}

fn numeric_attribute(main_thread: &MainThread<'_>, input: NodeRef, name: usize) -> Option<f64> {
    let value = attribute_units(main_thread, input, name)?;
    convert_string_to_number(type_state(input), &value)
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-min
pub(crate) fn minimum(main_thread: &MainThread<'_>, input: NodeRef) -> Option<f64> {
    // If the element has a min attribute, and the result of applying the algorithm to convert a string to a number to
    // the value of the min attribute is a number, then that number is the element's minimum; otherwise, if the type
    // attribute's current state defines a default minimum, then that is the minimum; otherwise, the element has no
    // minimum.
    if let Some(min) = numeric_attribute(main_thread, input, ak::fly_string_raw!("min")) {
        return Some(min);
    }

    // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-min-default
    (type_state(input) == INPUT_TYPE_STATE_RANGE).then_some(0.0)
}

/// https://html.spec.whatwg.org/multipage/input.html#attr-input-max
pub(crate) fn maximum(main_thread: &MainThread<'_>, input: NodeRef) -> Option<f64> {
    // If the element has a max attribute, and the result of applying the algorithm to convert a string to a number to
    // the value of the max attribute is a number, then that number is the element's maximum; otherwise, if the type
    // attribute's current state defines a default maximum, then that is the maximum; otherwise, the element has no
    // maximum.
    if let Some(max) = numeric_attribute(main_thread, input, ak::fly_string_raw!("max")) {
        return Some(max);
    }

    // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-max-default
    (type_state(input) == INPUT_TYPE_STATE_RANGE).then_some(100.0)
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-step-default
fn default_step(type_state: u8) -> f64 {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number):concept-input-step-default
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-step-default
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-step-default
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-step-default
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):concept-input-step-default
        INPUT_TYPE_STATE_NUMBER
        | INPUT_TYPE_STATE_RANGE
        | INPUT_TYPE_STATE_DATE
        | INPUT_TYPE_STATE_MONTH
        | INPUT_TYPE_STATE_WEEK => 1.0,
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-step-default
        // https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type=datetime-local):concept-input-step-default
        INPUT_TYPE_STATE_TIME | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => 60.0,
        _ => unreachable!("the step attribute applies to the type attribute state"),
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-step-scale
fn step_scale_factor(type_state: u8) -> f64 {
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number):concept-input-step-scale
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):concept-input-step-scale
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):concept-input-step-scale
        INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE | INPUT_TYPE_STATE_MONTH => 1.0,
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):concept-input-step-scale
        // https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type=datetime-local):concept-input-step-scale
        INPUT_TYPE_STATE_TIME | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => 1000.0,
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):concept-input-step-scale
        INPUT_TYPE_STATE_DATE => 86_400_000.0,
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):concept-input-step-scale
        INPUT_TYPE_STATE_WEEK => 604_800_000.0,
        _ => unreachable!("the step attribute applies to the type attribute state"),
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-step
pub(crate) fn allowed_value_step(main_thread: &MainThread<'_>, input: NodeRef) -> Option<f64> {
    let type_state = type_state(input);

    // 1. If the attribute does not apply, then there is no allowed value step.
    if !step_applies(type_state) {
        return None;
    }

    // 2. Otherwise, if the attribute is absent, then the allowed value step is the default step multiplied by the step
    //    scale factor.
    let Some(step_string) = attribute_units(main_thread, input, ak::fly_string_raw!("step")) else {
        return Some(default_step(type_state) * step_scale_factor(type_state));
    };

    // 3. Otherwise, if the attribute's value is an ASCII case-insensitive match for the string "any", then there is no
    //    allowed value step.
    if step_string.len() == 3
        && step_string
            .iter()
            .zip(b"any")
            .all(|(&unit, &expected)| unit < 0x80 && (unit as u8).to_ascii_lowercase() == expected)
    {
        return None;
    }

    // 4. Otherwise, if the rules for parsing floating-point number values, when they are applied to the attribute's
    //    value, return an error, zero, or a number less than zero, then the allowed value step is the default step
    //    multiplied by the step scale factor.
    // INTEROP: As with min and max, Chromium and WebKit require a complete number for step.
    let step = parse_numeric_input_attribute(&step_string);
    let Some(step) = step.filter(|&step| step > 0.0) else {
        return Some(default_step(type_state) * step_scale_factor(type_state));
    };

    // 5. Otherwise, the allowed value step is the number returned by the rules for parsing floating-point number
    //    values when they are applied to the attribute's value, multiplied by the step scale factor.
    // AD-HOC: HTML scales the fractional step as given. For compatibility, round it first for controls that can only
    //         represent whole days, months or weeks.
    let step = match type_state {
        INPUT_TYPE_STATE_DATE | INPUT_TYPE_STATE_MONTH | INPUT_TYPE_STATE_WEEK => step.round().max(1.0),
        _ => step,
    };
    Some(step * step_scale_factor(type_state))
}

/// https://html.spec.whatwg.org/multipage/input.html#concept-input-min-zero
fn step_base(main_thread: &MainThread<'_>, input: NodeRef) -> f64 {
    // 1. If the element has a min content attribute, and the result of applying the algorithm to convert a string to
    //    a number to the value of the min content attribute is not an error, then return that result.
    if let Some(min) = numeric_attribute(main_thread, input, ak::fly_string_raw!("min")) {
        return min;
    }

    // 2. If the element has a value content attribute, and the result of applying the algorithm to convert a string
    //    to a number to the value of the value content attribute is not an error, then return that result.
    if let Some(value) = numeric_attribute(main_thread, input, ak::fly_string_raw!("value")) {
        return value;
    }

    // 3. If a default step base is defined for this element given its type attribute's state, then return it.
    if type_state(input) == INPUT_TYPE_STATE_WEEK {
        // The default step base is −259,200,000 (the start of week 1970-W01).
        return -259_200_000.0;
    }

    // 4. Return zero.
    0.0
}

fn fractional_step_tolerance(step: f64) -> f64 {
    step / f64::from(1_u32 << f32::MANTISSA_DIGITS)
}

fn decimal_step_units(value: f64, base: f64, step: f64) -> Option<([i128; 3], i32)> {
    let [value, base, step] =
        [value, base, step].map(|n| ak::convert_to_decimal_exponential_form(n, ak::RemoveTrailingZeroes::Yes));
    let exponent = value.exponent.min(base.exponent).min(step.exponent);
    let scaled = |n: ak::DecimalExponentialForm| {
        if n.fraction == 0 {
            return Some(0);
        }
        let fraction = i128::from(n.fraction);
        let scale = 10_i128.checked_pow((n.exponent - exponent) as u32)?;
        scale.checked_mul(if n.sign { -fraction } else { fraction })
    };
    Some(([scaled(value)?, scaled(base)?, scaled(step)?], exponent))
}

// NB: Check alignment before converting the nearest step back to a double. For example, 17
//     and the closest multiple of 3e-15 are distinct in decimal but round to the same double.
fn decimal_step_remainder(value: f64, base: f64, step: f64) -> Option<(f64, f64, i32)> {
    let ([value, base, step], exponent) = decimal_step_units(value, base, step)?;
    let distance = value.abs_diff(base);
    let step = step as u128;
    Some(((distance % step) as f64, step as f64, exponent))
}

// NB: At 2^52 the distance from the step base can lose the half step. At 2^53 even a
//     neighboring integer can round back to the original value. Keep the integer through
//     validation, stepping and serialization, including the digits in the input's value.
#[derive(Clone, Copy)]
struct IntegerStep {
    value: i64,
    base: i64,
    step: i64,
}

impl IntegerStep {
    const EXACT_LIMIT: f64 = (1_u64 << f64::MANTISSA_DIGITS) as f64;
    // NB: Leave a digit for sums and differences in the 18-digit decimals used by
    //     other engines. The bounds also keep both candidates and the distance in i64.
    const LIMIT: f64 = 1e17;

    fn new(value: f64, base: f64, step: f64) -> Option<Self> {
        if ((value - base).abs() < Self::EXACT_LIMIT / 2.0
            && value.abs() < Self::EXACT_LIMIT / 2.0
            && base.abs() < Self::EXACT_LIMIT
            && step < Self::EXACT_LIMIT)
            || value.abs() >= Self::LIMIT
            || base.abs() >= Self::LIMIT
            || step >= Self::LIMIT
            || value.fract() != 0.0
            || base.fract() != 0.0
            || step.fract() != 0.0
        {
            return None;
        }
        Some(Self {
            value: value as i64,
            base: base as i64,
            step: step as i64,
        })
    }

    // NB: The number has already been parsed. Recover its exact integer when the decimal
    //     and the closest double differ, as in 9007199254740993 or 9.007199254740993e15.
    fn exact_integer(text: &[u16], number: f64) -> Option<i64> {
        let text = String::from_utf16(text).ok()?;
        if let Ok(integer) = text.parse::<i64>() {
            return (integer as f64 == number).then_some(integer);
        }
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
            None => (text.as_str(), 0),
        };
        let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{integer}{fraction}");
        // NB: Remove trailing zeroes before parsing the significand. It can otherwise
        //     overflow even for an integer in range, as in 90071992547409930000e-4.
        let significant = digits.trim_end_matches('0');
        let zeroes = i32::try_from(digits.len() - significant.len()).ok()?;
        let exponent = exponent
            .checked_sub(i32::try_from(fraction.len()).ok()?)?
            .checked_add(zeroes)?;
        let scale = 10_i64.checked_pow(u32::try_from(exponent).ok()?)?;
        let exact = significant.parse::<i64>().ok()?.checked_mul(scale)?;
        (exact as f64 == number).then_some(exact)
    }

    fn attribute(main_thread: &MainThread<'_>, input: NodeRef, name: usize, number: f64) -> Option<i64> {
        let text = attribute_units(main_thread, input, name)?;
        // NB: A valid min takes precedence over the value attribute even if its fractional
        //     part was lost in conversion. Only fall through when parsing itself failed.
        parse_numeric_input_attribute(&text)?;
        Some(Self::exact_integer(&text, number).unwrap_or(number as i64))
    }

    fn for_input(
        main_thread: &MainThread<'_>,
        input: NodeRef,
        text: Option<&[u16]>,
        value: f64,
        base: f64,
        step: f64,
    ) -> Option<Self> {
        let mut integers = Self::new(value, base, step)?;
        if !matches!(type_state(input), INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE) {
            return None;
        }
        if value.abs() >= Self::EXACT_LIMIT
            && let Some(text) = text
        {
            integers.value = Self::exact_integer(text, value).unwrap_or(integers.value);
        }
        if base.abs() >= Self::EXACT_LIMIT {
            integers.base = Self::attribute(main_thread, input, ak::fly_string_raw!("min"), base)
                .or_else(|| Self::attribute(main_thread, input, ak::fly_string_raw!("value"), base))
                .unwrap_or(integers.base);
        }
        if step >= Self::EXACT_LIMIT {
            integers.step =
                Self::attribute(main_thread, input, ak::fly_string_raw!("step"), step).unwrap_or(integers.step);
        }
        Some(integers)
    }

    fn candidates(self) -> [i64; 2] {
        let down = (self.value - self.base).rem_euclid(self.step);
        if down == 0 {
            return [self.value; 2];
        }
        let up = self.step - down;
        let lower = self.value - down;
        let upper = self.value + up;
        if up <= down { [upper, lower] } else { [lower, upper] }
    }

    // INTEROP: Chromium and WebKit waive a mismatch beyond 2^53 steps and
    //          step from the nearest multiple. Keep checking exact inputs as
    //          Firefox does if both integers survive conversion to a double
    //          and back to the shortest decimal representation.
    fn has_imprecise_index(self) -> bool {
        i128::from((self.value - self.base).abs()) > i128::from(self.step) << f64::MANTISSA_DIGITS
            && [self.value, self.base].into_iter().any(|number| {
                number.unsigned_abs() >= 1_u64 << f64::MANTISSA_DIGITS
                    && format_f64(number as f64) != number.to_string()
            })
    }

    fn has_step_mismatch(self) -> bool {
        (self.value - self.base) % self.step != 0 && !self.has_imprecise_index()
    }

    // NB: An explicit minimum is also the step base. Otherwise the range minimum is zero.
    fn minimum(self, minimum: f64) -> i64 {
        if minimum == self.base as f64 { self.base } else { 0 }
    }

    fn maximum(main_thread: &MainThread<'_>, input: NodeRef, maximum: f64) -> i64 {
        if maximum.abs() >= Self::EXACT_LIMIT
            && let Some(maximum) = Self::attribute(main_thread, input, ak::fly_string_raw!("max"), maximum)
        {
            return maximum;
        }
        maximum.floor() as i64
    }

    fn stepped(self, mut count: i64, is_down: bool) -> i128 {
        let mut value = self.value;
        let [first, second] = self.candidates();
        if first != self.value {
            if self.has_imprecise_index() {
                // INTEROP: Round ties away from the base in this case.
                value = if self.value < self.base && first - self.value == self.value - second {
                    second
                } else {
                    first
                };
            } else if count != 0 {
                value = if is_down { first.min(second) } else { first.max(second) };
                count -= 1;
            } else if (first - self.value).abs() <= self.step >> f32::MANTISSA_DIGITS {
                // INTEROP: Even with a zero count Chromium and WebKit round to the
                //          nearest step within 1/2^24 of a step. Keep the comparison
                //          in integer units so it remains exact for large steps.
                value = first;
            }
        }
        // NB: A 32-bit count times a 17-digit step fits in i128.
        let delta = i128::from(self.step) * i128::from(count);
        i128::from(value) + if is_down { -delta } else { delta }
    }
}

// NB: A range can be halfway between two steps even when their indices both round to
//     the same double. Compare the distances in a common decimal unit before serializing.
fn fractional_range_steps(value: f64, base: f64, step: f64) -> Option<(IntegerStep, i32)> {
    // NB: Whole steps must preserve the fractional part of the base. For fractional steps
    //     use this path when the index needs at least 15 digits before the decimal point,
    //     leaving no room for a half step at the precision used for serialization.
    if !step.is_finite() || step.fract() == 0.0 || (value - base).abs() < step * 1e14 {
        return None;
    }
    let ([scaled_value, base, step], exponent) = decimal_step_units(value, base, step)?;
    // NB: With at most 18 digits the distance and both candidates fit in i64.
    if scaled_value.unsigned_abs().max(base.unsigned_abs()).max(step as u128) >= 1_000_000_000_000_000_000 {
        return None;
    }
    Some((
        IntegerStep {
            value: scaled_value as i64,
            base: base as i64,
            step: step as i64,
        },
        exponent,
    ))
}

fn decimal_range_value(coefficient: i128, exponent: i32, minimum: f64, maximum: f64) -> Option<f64> {
    let in_range = |number| number >= minimum && (maximum < minimum || number <= maximum);
    // NB: Converting the coefficient to a double before scaling can round twice.
    let number = format!("{coefficient}e{exponent}").parse::<f64>().ok()?;
    if !in_range(number) {
        return None;
    }
    // INTEROP: Chromium, Firefox and WebKit serialize a snapped fractional range value
    //          with at most 15 significant digits. Do not round it past a bound.
    if coefficient.unsigned_abs() >= 10_u128.pow(f64::DIGITS) {
        let places = coefficient.unsigned_abs().ilog10() + 1 - f64::DIGITS;
        let divisor = 10_i128.pow(places);
        let rounded = (coefficient + coefficient.signum() * (divisor / 2)) / divisor;
        let exponent = exponent + places as i32;
        let rounded = format!("{rounded}e{exponent}").parse::<f64>().ok()?;
        if in_range(rounded) {
            return Some(rounded);
        }
    }
    Some(number)
}
// NB: A distant base can lose the half step in the index or in the product of the
//     index and the step. At 2^52 a double can no longer represent half-integers.
//     Subtract whole steps from the base to keep both calculations close to zero.
fn reduce_step_base(value: f64, base: f64, step: f64) -> f64 {
    if base.abs() <= value.abs() || !step.is_finite() {
        return base;
    }
    let distance = (value - base).abs();
    let unit = step.min(1.0);
    if distance < unit * (1_u64 << (f64::MANTISSA_DIGITS - 1)) as f64 {
        return base;
    }
    // INTEROP: Chromium, Firefox and WebKit use 18 decimal digits. Once
    //          the index or distance needs all 18 for its integer part,
    //          keep the existing fallback for indistinguishable steps.
    if distance >= unit * 1e17 {
        return base;
    }
    if step.fract() == 0.0 && base.fract() == 0.0 {
        return base % step;
    }
    if let Some((remainder, _, exponent)) = decimal_step_remainder(base, 0.0, step)
        && -exponent <= f64::MAX_10_EXP
    {
        return (remainder / 10.0_f64.powi(-exponent)).copysign(base);
    }
    base
}

/// Whether `value` is an integral number of steps from `base`.
fn is_step_aligned(value: f64, base: f64, step: f64) -> bool {
    debug_assert!(step > 0.0);
    if let Some(integers) = IntegerStep::new(value, base, step) {
        return !integers.has_step_mismatch();
    }
    let base = reduce_step_base(value, base, step);
    let distance = (value - base).abs();
    // NB: If even the reduced index exceeds 2^53, adjacent indices can coincide. In that case
    //     step_candidates() leaves the value alone, and validation accepts it as aligned.
    if distance > step * (1_u64 << f64::MANTISSA_DIGITS) as f64 || !step.is_finite() {
        return true;
    }
    if step.fract() == 0.0 {
        if base.fract() == 0.0 {
            return value.fract() == 0.0 && distance % step == 0.0;
        }
        // NB: Adding a whole step can round away a digit of a fractional base. Accept the same
        //     representable value that stepping and range sanitization produce.
        return step_candidates(value, base, step)[0] == value;
    }

    // INTEROP: Chromium allows a small error for fractional steps. Use decimal units when possible
    //          so that an exact multiple like 100000000.1 with a step of 0.1 passes this check.
    let (remainder, step, _) = decimal_step_remainder(value, base, step).unwrap_or_else(|| (distance % step, step, 0));
    let tolerance = fractional_step_tolerance(step);
    remainder.min(step - remainder) <= tolerance
}

/// https://html.spec.whatwg.org/multipage/input.html#has-a-periodic-domain
fn has_periodic_domain(type_state: u8) -> bool {
    type_state == INPUT_TYPE_STATE_TIME
}

/// https://html.spec.whatwg.org/multipage/input.html#has-a-reversed-range
fn has_reversed_range(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    let (Some(minimum), Some(maximum)) = (minimum(main_thread, input), maximum(main_thread, input)) else {
        return false;
    };
    // An element has a reversed range if it has a periodic domain and its maximum is less than its minimum.
    has_periodic_domain(type_state(input)) && maximum < minimum
}

fn is_number_underflowing(main_thread: &MainThread<'_>, input: NodeRef, number: f64) -> bool {
    // https://html.spec.whatwg.org/multipage/input.html#the-min-and-max-attributes%3Asuffering-from-an-underflow-2
    // When the element has a minimum and does not have a reversed range,
    let Some(minimum) = minimum(main_thread, input) else {
        return false;
    };
    if !has_reversed_range(main_thread, input) {
        // and the number obtained from that algorithm is less than the minimum, the element is suffering from an
        // underflow.
        return number < minimum;
    }

    let Some(maximum) = maximum(main_thread, input) else {
        return false;
    };
    // https://html.spec.whatwg.org/multipage/input.html#the-min-and-max-attributes%3Asuffering-from-an-underflow-3
    // When an element has a reversed range, and the number obtained from that algorithm is more than the maximum and
    // less than the minimum, the element is simultaneously suffering from an underflow and suffering from an overflow.
    number > maximum && number < minimum
}

fn is_number_overflowing(main_thread: &MainThread<'_>, input: NodeRef, number: f64) -> bool {
    // https://html.spec.whatwg.org/multipage/input.html#the-min-and-max-attributes%3Asuffering-from-an-overflow-2
    // When the element has a maximum and does not have a reversed range,
    let Some(maximum) = maximum(main_thread, input) else {
        return false;
    };
    if !has_reversed_range(main_thread, input) {
        // and the number obtained from that algorithm is more than the maximum, the element is suffering from an
        // overflow.
        return number > maximum;
    }

    let Some(minimum) = minimum(main_thread, input) else {
        return false;
    };
    // https://html.spec.whatwg.org/multipage/input.html#the-min-and-max-attributes%3Asuffering-from-an-underflow-3
    // When an element has a reversed range, and the number obtained from that algorithm is more than the maximum and
    // less than the minimum, the element is simultaneously suffering from an underflow and suffering from an overflow.
    number > maximum && number < minimum
}

/// https://html.spec.whatwg.org/multipage/input.html#the-step-attribute%3Asuffering-from-a-step-mismatch
fn is_number_mismatching_step(main_thread: &MainThread<'_>, input: NodeRef, text: &[u16], number: f64) -> bool {
    // When the element has an allowed value step,
    let Some(allowed_value_step) = allowed_value_step(main_thread, input) else {
        return false;
    };
    // and that number subtracted from the step base is not an integral multiple of the allowed value step, the element
    // is suffering from a step mismatch.
    let base = step_base(main_thread, input);
    if let Some(integers) = IntegerStep::for_input(main_thread, input, Some(text), number, base, allowed_value_step) {
        return integers.has_step_mismatch();
    }
    !is_step_aligned(number, base, allowed_value_step)
}

/// The two steps surrounding a value, nearer one first and preferring the higher one for ties.
fn step_candidates(value: f64, base: f64, step: f64) -> [f64; 2] {
    debug_assert!(step > 0.0);
    if let Some(integers) = IntegerStep::new(value, base, step) {
        return integers.candidates().map(|candidate| candidate as f64);
    }
    let base = reduce_step_base(value, base, step);
    let position = (value - base) / step;
    // NB: At this distance from the base, consecutive step indices no longer fit in a double.
    if !step.is_finite() || position.abs() > (1_u64 << f64::MANTISSA_DIGITS) as f64 {
        return [value; 2];
    }

    // INTEROP: Browsers align values in decimal. Work in integer multiples of the smallest
    //          decimal place in the base and step, so 0.15 is halfway between 0.1 and 0.2.
    let decimal_places = |n: f64| {
        if n.fract() == 0.0 {
            return 0;
        }
        -ak::convert_to_decimal_exponential_form(n, ak::RemoveTrailingZeroes::Yes).exponent
    };
    let precision = decimal_places(base).max(decimal_places(step));
    let scale = 10.0_f64.powi(precision);
    let (scaled_base, scaled_step, scale) =
        if precision > 0 && base.abs().max(step).max(value.abs()) * scale < (1_u64 << f64::MANTISSA_DIGITS) as f64 {
            ((base * scale).round(), (step * scale).round(), scale)
        } else {
            (base, step, 1.0)
        };
    let at = |index: f64| (scaled_base + index * scaled_step) / scale;

    // NB: Dividing by the step can round the position to an integer even if value is just above or
    //     below that step. Compare the value with the decimal step before choosing its neighbors.
    let index = position.round();
    let candidate = at(index);
    // NB: Reconstructing an aligned value can move it by a step when the index loses precision.
    //     Check for an exact decimal multiple. A range still needs to snap values that only pass
    //     validation because they are within the step mismatch tolerance.
    if value == candidate || matches!(decimal_step_remainder(value, base, step), Some((0.0, ..))) {
        return [value; 2];
    }
    let lower = if value < candidate { index - 1.0 } else { index };
    let upper = lower + 1.0;
    let midpoint = lower + 0.5;
    let prefer_upper = if midpoint == lower || midpoint == upper {
        at(upper) - value <= value - at(lower)
    } else {
        value >= at(midpoint)
    };
    if prefer_upper {
        [at(upper), at(lower)]
    } else {
        [at(lower), at(upper)]
    }
}

fn step_bounds(value: f64, base: f64, step: f64) -> [f64; 2] {
    let [first, second] = step_candidates(value, base, step);
    [first.min(second), first.max(second)]
}

fn representable_step(type_state: u8, step: f64) -> f64 {
    if !matches!(type_state, INPUT_TYPE_STATE_TIME | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME)
        || !step.is_finite()
        || step.fract() == 0.0
    {
        return step;
    }

    let decimal = ak::convert_to_decimal_exponential_form(step, ak::RemoveTrailingZeroes::Yes);
    let mut numerator = u128::from(decimal.fraction);
    let Some(mut denominator) = 10_u128.checked_pow(decimal.exponent.unsigned_abs()) else {
        return 1.0;
    };
    let (mut previous, mut spacing) = (0, 1);
    while denominator != 0 {
        let quotient = numerator / denominator;
        (previous, spacing) = (spacing, previous + quotient * spacing);
        if spacing != 0 && is_step_aligned(spacing as f64, 0.0, step) {
            break;
        }
        (numerator, denominator) = (denominator, numerator % denominator);
    }
    spacing as f64
}

// NB: A suggestion must still be valid when the user enters its text.
fn is_valid_step_suggestion(main_thread: &MainThread<'_>, input: NodeRef, value: f64, serialized: &str) -> bool {
    let units = serialized.encode_utf16().collect::<Vec<_>>();
    convert_string_to_number(type_state(input), &units) == Some(value)
        && !is_number_mismatching_step(main_thread, input, &units, value)
}

pub(crate) fn nearest_step_values(main_thread: &mut MainThread<'_>, input: NodeRef) -> [Option<String>; 2] {
    let Some(step) = allowed_value_step(main_thread, input) else {
        return [None, None];
    };
    let base = step_base(main_thread, input);
    let type_state = type_state(input);
    let input_value = value(input);
    let input_value = input_value.to_utf16();
    let Some(value) = convert_string_to_number(type_state, &input_value) else {
        return [None, None];
    };
    // NB: With a step of 2 and a minimum of 9007199254740993, neither neighbor
    //     of 9007199254740994 can be suggested as a double.
    if let Some(integers) = IntegerStep::for_input(main_thread, input, Some(&input_value), value, base, step) {
        let minimum = minimum(main_thread, input).map(|min| integers.minimum(min));
        let maximum = maximum(main_thread, input).map(|max| IntegerStep::maximum(main_thread, input, max));
        let [a, b] = integers.candidates();
        return [a.min(b), a.max(b)].map(|candidate| {
            if minimum.is_some_and(|min| candidate < min) || maximum.is_some_and(|max| candidate > max) {
                return None;
            }
            let serialized = candidate.to_string();
            is_valid_step_suggestion(main_thread, input, candidate as f64, &serialized).then_some(serialized)
        });
    }

    let spacing = representable_step(type_state, step);
    let candidates = if spacing == step {
        step_bounds(value, base, step)
    } else {
        // NB: Time strings can only express whole milliseconds. Find multiples of the
        //     fractional step that are also representable as a time.
        let position = (value - base) / spacing;
        [(position.floor(), -1.0), (position.ceil(), 1.0)].map(|(mut index, direction)| {
            if !is_step_aligned(index * spacing, 0.0, step) {
                let remainder = spacing % step;
                let drift = remainder.min(step - remainder);
                let tolerance = fractional_step_tolerance(step);
                if drift > 0.0 && drift <= tolerance {
                    let distance_to_alignment = (-direction * index * drift).rem_euclid(step);
                    index += direction * ((distance_to_alignment - tolerance) / drift).ceil();
                }
            }

            base + index * spacing
        })
    };
    candidates.map(|value| {
        if !value.is_finite() {
            return None;
        }
        if is_number_underflowing(main_thread, input, value) || is_number_overflowing(main_thread, input, value) {
            return None;
        }
        let serialized = convert_number_to_string(type_state, value);
        is_valid_step_suggestion(main_thread, input, value, &serialized)
            .then(|| display_value(main_thread, input, value))
    })
}

pub(crate) fn display_value(main_thread: &mut MainThread<'_>, input: NodeRef, value: f64) -> String {
    let type_state = type_state(input);
    let serialized = convert_number_to_string(type_state, value);
    match type_state {
        INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE => serialized,
        INPUT_TYPE_STATE_WEEK => match serialized.split_once("-W") {
            Some((year, week)) => format!("Week {week}, {year}"),
            None => serialized,
        },
        _ => {
            let milliseconds = if type_state == INPUT_TYPE_STATE_MONTH {
                let year = 1970 + (value / 12.0).floor() as i64;
                days_since_epoch(year, value.rem_euclid(12.0) as u32 + 1, 1) as f64 * MS_PER_DAY
            } else {
                value
            };
            if milliseconds.abs() > MAX_TIME_VALUE || milliseconds % MS_PER_SECOND != 0.0 {
                return serialized;
            }
            date_time_fields::format_value(main_thread, input, milliseconds)
        }
    }
}

/// What `input` is suffering from among an underflow, an overflow and a step mismatch, as the VALIDITY_* bits of
/// html/constraint_validation.rs.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-underflow
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-an-overflow
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-step-mismatch
pub(crate) fn range_and_step_validity_flags(main_thread: &mut MainThread<'_>, input: NodeRef, wanted: u16) -> u16 {
    use crate::html::constraint_validation::VALIDITY_RANGE_OVERFLOW;
    use crate::html::constraint_validation::VALIDITY_RANGE_UNDERFLOW;
    use crate::html::constraint_validation::VALIDITY_STEP_MISMATCH;
    use crate::html::constraint_validation::VALIDITY_STOP_AT_FIRST;

    // OPTIMIZATION: The states that define no algorithm to convert a string to a number never get a number, which spares
    //               reading the value.
    let type_state = type_state(input);
    if !value_as_number_applies(type_state) {
        return 0;
    }

    // and the result of applying the algorithm to convert a string to a number to the string given by the element's
    // value is a number
    let input_value = value(input);
    let input_value = input_value.to_utf16();
    let Some(number) = convert_string_to_number(type_state, &input_value) else {
        return 0;
    };
    let stop_at_first = wanted & VALIDITY_STOP_AT_FIRST != 0;
    let mut flags = 0;
    if wanted & VALIDITY_RANGE_UNDERFLOW != 0 && is_number_underflowing(main_thread, input, number) {
        flags |= VALIDITY_RANGE_UNDERFLOW;
    }
    if !(stop_at_first && flags != 0)
        && wanted & VALIDITY_RANGE_OVERFLOW != 0
        && is_number_overflowing(main_thread, input, number)
    {
        flags |= VALIDITY_RANGE_OVERFLOW;
    }
    if !(stop_at_first && flags != 0)
        && wanted & VALIDITY_STEP_MISMATCH != 0
        && is_number_mismatching_step(main_thread, input, &input_value, number)
    {
        flags |= VALIDITY_STEP_MISMATCH;
    }
    flags
}

/// https://html.spec.whatwg.org/multipage/input.html#valid-e-mail-address
/// NB: This matches what the regular expression the specification gives matches:
///     ^[a-zA-Z0-9.!#$%&'*+\/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$
fn is_valid_email_address(address: &[u16]) -> bool {
    let is_alphanumeric = |code_unit: u16| u8::try_from(code_unit).is_ok_and(|byte| byte.is_ascii_alphanumeric());
    let is_local_part_code_unit = |code_unit: u16| {
        is_alphanumeric(code_unit) || u8::try_from(code_unit).is_ok_and(|byte| b".!#$%&'*+/=?^_`{|}~-".contains(&byte))
    };
    let is_label = |label: &[u16]| {
        let (Some(&first), Some(&last)) = (label.first(), label.last()) else {
            return false;
        };
        label.len() <= 63
            && is_alphanumeric(first)
            && is_alphanumeric(last)
            && label
                .iter()
                .all(|&code_unit| is_alphanumeric(code_unit) || code_unit == u16::from(b'-'))
    };
    let Some(at) = address.iter().position(|&code_unit| code_unit == u16::from(b'@')) else {
        return false;
    };
    let (local_part, domain) = (&address[..at], &address[at + 1..]);
    !local_part.is_empty()
        && local_part.iter().all(|&code_unit| is_local_part_code_unit(code_unit))
        && domain.split(|&code_unit| code_unit == u16::from(b'.')).all(is_label)
}

/// Whether `input` is suffering from a type mismatch.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-a-type-mismatch
pub(crate) fn suffering_from_a_type_mismatch(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    match type_state(input) {
        // https://html.spec.whatwg.org/multipage/input.html#url-state-(type%3Durl)%3Asuffering-from-a-type-mismatch
        INPUT_TYPE_STATE_URL => {
            // While the value of the element is neither the empty string nor a valid absolute URL, the element is
            // suffering from a type mismatch.
            // AD-HOC: https://github.com/whatwg/html/issues/11083 and https://github.com/web-platform-tests/wpt/pull/51011
            //         We intentionally don't check if the value is a "valid absolute URL", because that's not what other
            //         engines actually do. So we instead just implement what matches the behavior in existing engines.
            let value = value(input);
            !value.is_empty() && basic_parse(value.as_units(), BasicParseOptions::new()).is_none()
        }

        // https://html.spec.whatwg.org/multipage/input.html#email-state-(type%3Demail)%3Asuffering-from-a-type-mismatch
        INPUT_TYPE_STATE_EMAIL => {
            let value = value(input);
            if value.is_empty() {
                return false;
            }
            let value = value.to_utf16();

            // When the multiple attribute is not specified on the element: While the value of the element is neither
            // the empty string nor a single valid email address, the element is suffering from a type mismatch.
            if !input_has_attribute(main_thread, input, ak::fly_string_raw!("multiple")) {
                return !is_valid_email_address(&value);
            }

            // When the multiple attribute is specified on the element: While the value of the element is not a valid
            // email address list, the element is suffering from a type mismatch.
            // https://html.spec.whatwg.org/multipage/input.html#valid-e-mail-address-list
            // A valid email address list is a set of comma-separated tokens, where each token is itself a valid email
            // address. To obtain the list of tokens from a valid email address list, an implementation must split the
            // string on commas.
            !value
                .split(|&code_unit| code_unit == u16::from(b','))
                .all(is_valid_email_address)
        }

        _ => false,
    }
}

/// The compiled pattern regular expression of `input`, or none where it has none.
/// https://html.spec.whatwg.org/multipage/input.html#compiled-pattern-regular-expression
fn compiled_pattern_regular_expression(main_thread: &MainThread<'_>, input: NodeRef) -> Option<Regex> {
    // 1. If the element does not have a pattern attribute specified, then return nothing. The element has no compiled pattern regular expression.
    // 2. Let pattern be the value of the pattern attribute of the element.
    let pattern = attribute_units(main_thread, input, ak::fly_string_raw!("pattern"))?;

    // 3. Let regexpCompletion be RegExpCreate(pattern, "v").
    let flags = Flags {
        unicode_sets: true,
        ..Flags::default()
    };

    // 4. If regexpCompletion is an abrupt completion, then return nothing. The element has no compiled pattern regular expression.
    Regex::compile_utf16(&pattern, flags, |_| ()).ok()?;

    // 5. Let anchoredPattern be the string "^(?:", followed by pattern, followed by ")$".
    let anchored_pattern: Vec<u16> = "^(?:"
        .encode_utf16()
        .chain(pattern.iter().copied())
        .chain(")$".encode_utf16())
        .collect();

    // 6. Return ! RegExpCreate(anchoredPattern, "v").
    Regex::compile_utf16(&anchored_pattern, flags, |_| ()).ok()
}

/// Whether `input` is suffering from a pattern mismatch.
/// https://html.spec.whatwg.org/multipage/input.html#the-pattern-attribute%3Asuffering-from-a-pattern-mismatch
pub(crate) fn suffering_from_a_pattern_mismatch(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    // If the element's value is not the empty string, and either the element's multiple attribute is not specified or
    // it does not apply to the input element given its type attribute's current state, and the element has a compiled
    // pattern regular expression but that regular expression does not match the element's value, then the element is
    // suffering from a pattern mismatch.

    // If the element's value is not the empty string, and the element's multiple attribute is specified and applies to
    // the input element, and the element has a compiled pattern regular expression but that regular expression does not
    // match each of the element's values, then the element is suffering from a pattern mismatch.

    let facts = input_state::facts(type_state(input));
    if facts & INPUT_FACT_PATTERN_APPLIES == 0 {
        return false;
    }

    let value = value(input);
    if value.is_empty() {
        return false;
    }

    let Some(regexp) = compiled_pattern_regular_expression(main_thread, input) else {
        return false;
    };
    let matches = |value: &[u16]| regexp.test(value, 0) == VmResult::Match;

    let value = value.to_utf16();
    if input_has_attribute(main_thread, input, ak::fly_string_raw!("multiple"))
        && facts & INPUT_FACT_MULTIPLE_APPLIES != 0
    {
        assert_eq!(type_state(input), INPUT_TYPE_STATE_EMAIL);
        // NB: Empty values are skipped, as AK's splitting has it.
        return !value
            .split(|&code_unit| code_unit == u16::from(b','))
            .filter(|value| !value.is_empty())
            .all(matches);
    }

    !matches(&value)
}

/// Whether `input` is suffering from bad input.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#suffering-from-bad-input
pub(crate) fn suffering_from_bad_input(main_thread: &mut MainThread<'_>, input: NodeRef) -> bool {
    let type_state = type_state(input);
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#email-state-(type%3Demail)%3Asuffering-from-bad-input
        // While the user interface is representing input that the user agent cannot convert to punycode, the control
        // is suffering from bad input.
        // FIXME: Implement this once email addresses are converted to punycode.

        // https://html.spec.whatwg.org/multipage/input.html#email-state-(type%3Demail)%3Asuffering-from-bad-input-2
        // While the user interface describes a situation where an individual value contains a U+002C COMMA (,) or is
        // representing input that the user agent cannot convert to punycode, the control is suffering from bad input.
        // FIXME: Implement this once email addresses are converted to punycode.

        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type%3Ddate)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid date string, the
        // control is suffering from bad input.
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type%3Dmonth)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid month string, the
        // control is suffering from bad input.
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type%3Dweek)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid week string, the
        // control is suffering from bad input.
        // https://html.spec.whatwg.org/multipage/#time-state-(type=time):suffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid time string, the
        // control is suffering from bad input.
        // https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type%3Ddatetime-local)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid normalized local date
        // and time string, the control is suffering from bad input.
        INPUT_TYPE_STATE_DATE
        | INPUT_TYPE_STATE_MONTH
        | INPUT_TYPE_STATE_WEEK
        | INPUT_TYPE_STATE_TIME
        | INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => {
            if date_time_fields::has_fields(input) {
                return date_time_fields::describe_bad_input(input);
            }
            let relevant_value = text_control::relevant_value(main_thread, input);
            !relevant_value.is_empty() && !is_valid_value_string(type_state, &relevant_value.to_utf16())
        }

        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type%3Dnumber)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid floating-point
        // number, the control is suffering from bad input.
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type%3Drange)%3Asuffering-from-bad-input
        // While the user interface describes input that the user agent cannot convert to a valid floating-point
        // number, the control is suffering from bad input.
        INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE => {
            let relevant_value = text_control::relevant_value(main_thread, input);
            !relevant_value.is_empty() && !is_valid_floating_point_number(&relevant_value.to_utf16())
        }

        // https://html.spec.whatwg.org/multipage/input.html#color-state-(type%3Dcolor)%3Asuffering-from-bad-input
        // While the element's value is not the empty string and parsing it returns failure, the control is suffering
        // from bad input.
        INPUT_TYPE_STATE_COLOR => {
            let relevant_value = text_control::relevant_value(main_thread, input);
            !relevant_value.is_empty() && !color_well::parses_as_a_css_color_value(&relevant_value)
        }

        _ => false,
    }
}

/// https://infra.spec.whatwg.org/#strip-newlines
fn strip_newlines(value: &[u16]) -> impl Iterator<Item = u16> {
    value
        .iter()
        .copied()
        .filter(|&unit| unit != u16::from(b'\r') && unit != u16::from(b'\n'))
}

fn strip_newlines_and_trim(value: &[u16]) -> impl Iterator<Item = u16> {
    // OPTIMIZATION: CR and LF are ASCII whitespace, so we can trim first without allocating an intermediate string.
    strip_newlines(strip_leading_and_trailing_ascii_whitespace(value))
}

/// Whether `units` hold a newline, a U+000A LF or U+000D CR.
pub(crate) fn has_newline(units: ak::Utf16StringUnits<'_>) -> bool {
    match units {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
            units.iter().any(|&unit| unit == b'\r' || unit == b'\n')
        }
        ak::Utf16StringUnits::Utf16(units) => units
            .iter()
            .any(|&unit| unit == u16::from(b'\r') || unit == u16::from(b'\n')),
    }
}

/// https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm
///
/// For any type attribute state but the Color state, whose algorithm C++ runs. `dirty_value` is the dirty value flag
/// of `input`.
pub(crate) fn value_sanitization_algorithm(
    main_thread: &MainThread<'_>,
    input: NodeRef,
    value: &[u16],
    dirty_value: bool,
) -> Vec<u16> {
    let type_state = type_state(input);
    match type_state {
        // https://html.spec.whatwg.org/multipage/input.html#text-(type=text)-state-and-search-state-(type=search):value-sanitization-algorithm
        // https://html.spec.whatwg.org/multipage/input.html#telephone-state-(type=tel):value-sanitization-algorithm
        // https://html.spec.whatwg.org/multipage/input.html#password-state-(type=password):value-sanitization-algorithm
        INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_SEARCH | INPUT_TYPE_STATE_TELEPHONE | INPUT_TYPE_STATE_PASSWORD => {
            // Strip newlines from the value.
            strip_newlines(value).collect()
        }
        // https://html.spec.whatwg.org/multipage/input.html#url-state-(type=url):value-sanitization-algorithm
        INPUT_TYPE_STATE_URL => {
            // Strip newlines from the value, then strip leading and trailing ASCII whitespace from the value.
            strip_newlines_and_trim(value).collect()
        }
        // https://html.spec.whatwg.org/multipage/input.html#email-state-(type=email):value-sanitization-algorithm
        // https://html.spec.whatwg.org/multipage/input.html#email-state-(type=email):value-sanitization-algorithm-2
        INPUT_TYPE_STATE_EMAIL => {
            if !input_has_attribute(main_thread, input, ak::fly_string_raw!("multiple")) {
                // Strip newlines from the value, then strip leading and trailing ASCII whitespace from the value.
                return strip_newlines_and_trim(value).collect();
            }

            // 1. Split on commas the element's value, strip leading and trailing ASCII whitespace from each resulting
            //    token, if any, and let the element's values be the (possibly empty) resulting list of (possibly
            //    empty) tokens, maintaining the original order.
            // 2. Set the element's value to the result of concatenating the element's values, separating each value
            //    from the next by a single U+002C COMMA character (,), maintaining the list's order.
            let mut result = Vec::with_capacity(value.len());
            for (index, token) in value.split(|&unit| unit == u16::from(b',')).enumerate() {
                if index > 0 {
                    result.push(u16::from(b','));
                }
                // INTEROP: Browsers also strip newlines within each address, as for a single address.
                result.extend(strip_newlines_and_trim(token));
            }
            result
        }
        // https://html.spec.whatwg.org/multipage/input.html#number-state-(type=number):value-sanitization-algorithm
        INPUT_TYPE_STATE_NUMBER => {
            // If the value of the element is not a valid floating-point number, then set it to the empty string
            // instead.
            if parse_valid_floating_point_number(value).is_none() {
                // INTEROP: Chromium, Firefox and WebKit read a value attribute like "1.e2" as 100.
                //          Like Firefox, normalize it to a valid number and keep the stricter grammar
                //          for assignments to the value IDL attribute.
                if !dirty_value && let Some(number) = parse_numeric_input_attribute(value) {
                    return utf16_units(&format_f64(number));
                }
                return Vec::new();
            }
            value.to_vec()
        }
        // https://html.spec.whatwg.org/multipage/input.html#date-state-(type=date):value-sanitization-algorithm
        // If the value of the element is not a valid date string, then set it to the empty string instead.
        // https://html.spec.whatwg.org/multipage/input.html#month-state-(type=month):value-sanitization-algorithm
        // If the value of the element is not a valid month string, then set it to the empty string instead.
        // https://html.spec.whatwg.org/multipage/input.html#week-state-(type=week):value-sanitization-algorithm
        // If the value of the element is not a valid week string, then set it to the empty string instead.
        // https://html.spec.whatwg.org/multipage/input.html#time-state-(type=time):value-sanitization-algorithm
        // If the value of the element is not a valid time string, then set it to the empty string instead.
        INPUT_TYPE_STATE_DATE | INPUT_TYPE_STATE_MONTH | INPUT_TYPE_STATE_WEEK | INPUT_TYPE_STATE_TIME => {
            if is_valid_value_string(type_state, value) {
                value.to_vec()
            } else {
                Vec::new()
            }
        }
        // https://html.spec.whatwg.org/multipage/input.html#local-date-and-time-state-(type=datetime-local):value-sanitization-algorithm
        INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => {
            // If the value of the element is a valid local date and time string, then set it to a valid normalized
            // local date and time string representing the same date and time; otherwise, set it to the empty string
            // instead.
            if dates::is_valid_local_date_and_time_string(value) {
                return dates::normalize_local_date_and_time_string(value);
            }
            Vec::new()
        }
        // https://html.spec.whatwg.org/multipage/input.html#range-state-(type=range):value-sanitization-algorithm
        INPUT_TYPE_STATE_RANGE => {
            let minimum = minimum(main_thread, input).expect("the Range state defines a default minimum");
            let maximum = maximum(main_thread, input).expect("the Range state defines a default maximum");

            // If the value of the element is not a valid floating-point number, then set it to the best
            // representation, as a floating-point number, of the default value.
            // NB: Only recover exact integer digits from a value that was actually used.
            //     A rejected string can round to the same double as the default.
            let (mut number_value, value_text) = match parse_valid_floating_point_number(value) {
                // AD-HOC: Use the default value if the value has not been set.
                Some(number)
                    if dirty_value || input_has_attribute(main_thread, input, ak::fly_string_raw!("value")) =>
                {
                    (number, Some(value))
                }
                // The default value is the minimum plus half the difference between the minimum and the maximum,
                // unless the maximum is less than the minimum, in which case the default value is the minimum.
                _ if maximum < minimum => (minimum, None),
                _ => (minimum + ((maximum - minimum) / 2.0), None),
            };

            let value_before_clamping = number_value;

            // When the element is suffering from an overflow, if the maximum is not less than the minimum, the user
            // agent must set the element's value to a valid floating-point number that represents the maximum.
            if is_number_overflowing(main_thread, input, number_value) {
                number_value = maximum;
            }

            // When the element is suffering from an underflow, the user agent must set the element's value to the best
            // representation, as a floating-point number, of the minimum.
            if is_number_underflowing(main_thread, input, number_value) {
                number_value = minimum;
            }

            // When the element is suffering from a step mismatch, the user agent must round the element's value to
            // the nearest number for which the element would not suffer from a step mismatch, and which is greater
            // than or equal to the minimum, and, if the maximum is not less than the minimum, which is less than or
            // equal to the maximum, if there is a number that matches these constraints. If two numbers match these
            // constraints, then user agents must use the one nearest to positive infinity.
            // INTEROP: Range inputs snap to the step even when the value is within the tolerance for validation.
            if let Some(allowed_step) = allowed_value_step(main_thread, input) {
                let step_base = step_base(main_thread, input);
                if let Some(mut integers) =
                    IntegerStep::for_input(main_thread, input, value_text, number_value, step_base, allowed_step)
                {
                    let lower = integers.minimum(minimum);
                    let upper = IntegerStep::maximum(main_thread, input, maximum);
                    // NB: Clamping to a bound must preserve its last digit, even when it
                    //     maps to the same double as an adjacent value.
                    integers.value = if upper < lower || value_before_clamping < minimum {
                        lower
                    } else if value_before_clamping > maximum {
                        upper
                    } else {
                        integers.value.clamp(lower, upper)
                    };
                    for candidate in integers.candidates() {
                        if candidate >= lower && (upper < lower || candidate <= upper) {
                            return utf16_units(&candidate.to_string());
                        }
                    }
                } else if let Some((integers, exponent)) = fractional_range_steps(number_value, step_base, allowed_step)
                {
                    for candidate in integers.candidates() {
                        if candidate == integers.value {
                            break;
                        }
                        if let Some(number) = decimal_range_value(i128::from(candidate), exponent, minimum, maximum) {
                            return utf16_units(&format_f64(number));
                        }
                    }
                } else {
                    for nearest_number in step_candidates(number_value, step_base, allowed_step) {
                        if nearest_number >= minimum && (maximum < minimum || nearest_number <= maximum) {
                            return utf16_units(&format_f64(nearest_number));
                        }
                    }
                }
            }

            utf16_units(&format_f64(number_value))
        }
        _ => value.to_vec(),
    }
}

fn utf16_units(string: &str) -> Vec<u16> {
    string.encode_utf16().collect()
}

/// Whether `value` is a valid string for the dates and times type attribute state `type_state`: a valid date string,
/// a valid month string, a valid week string, a valid time string or a valid local date and time string.
fn is_valid_value_string(type_state: u8, value: &[u16]) -> bool {
    match type_state {
        INPUT_TYPE_STATE_DATE => dates::is_valid_date_string(value),
        INPUT_TYPE_STATE_MONTH => dates::is_valid_month_string(value),
        INPUT_TYPE_STATE_WEEK => dates::is_valid_week_string(value),
        INPUT_TYPE_STATE_TIME => dates::is_valid_time_string(value),
        INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => dates::is_valid_local_date_and_time_string(value),
        _ => unreachable!("only the dates and times states have valid value strings"),
    }
}

/// An exception that the algorithms of the input element throw.
pub enum InputException {
    /// A TypeError with the message.
    TypeError(&'static str),
    /// An "InvalidStateError" DOMException with the message.
    InvalidState(&'static str),
    /// An "IndexSizeError" DOMException with the message.
    IndexSize(&'static str),
}

/// Sets the value of `input` to `value`, as the value IDL attribute's setter does.
fn set_value(main_thread: &mut MainThread<'_>, input: NodeRef, value: &str) -> Result<(), InputException> {
    input_state::set_value(main_thread, input, string(value))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn value_as_number(input: NodeRef) -> f64 {
    let type_state = type_state(input);
    // On getting, if the valueAsNumber attribute does not apply, as defined for the input element's type attribute's
    // current state, then return a Not-a-Number (NaN) value.
    if !value_as_number_applies(type_state) {
        return f64::NAN;
    }

    // Otherwise, run the algorithm to convert a string to a number defined for that state to the element's value; if
    // the algorithm returned a number, then return it, otherwise, return a Not-a-Number (NaN) value.
    convert_string_to_number(type_state, &value(input).to_utf16()).unwrap_or(f64::NAN)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub(crate) fn set_value_as_number(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: f64,
) -> Result<(), InputException> {
    let type_state = type_state(input);

    // On setting, if the new value is infinite, then throw a TypeError exception.
    // NB: This throws for NaN as well.
    if !value.is_finite() {
        return Err(InputException::TypeError("valueAsNumber: Value is infinite"));
    }

    // Otherwise, if the valueAsNumber attribute does not apply, as defined for the input element's type attribute's
    // current state, then throw an "InvalidStateError" DOMException.
    if !value_as_number_applies(type_state) {
        return Err(InputException::InvalidState("valueAsNumber: Invalid input type used"));
    }

    // Otherwise, if the new value is a Not-a-Number (NaN) value, then set the value of the element to the empty string.
    // Otherwise, run the algorithm to convert a number to a string, as defined for that state, on the new value, and
    // set the value of the element to the resulting string.
    set_value(main_thread, input, &convert_number_to_string(type_state, value))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// The time value of the Date object, or none for null.
pub(crate) fn value_as_date(input: NodeRef) -> Option<f64> {
    let type_state = type_state(input);
    // On getting, if the valueAsDate attribute does not apply, as defined for the input element's type attribute's
    // current state, then return null.
    if !value_as_date_applies(type_state) {
        return None;
    }

    // Otherwise, run the algorithm to convert a string to a Date object defined for that state to the element's value;
    // if the algorithm returned a Date object, then return it, otherwise, return null.
    convert_string_to_date(type_state, &value(input).to_utf16())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// `value` is the time value of the Date object, or none for null.
pub(crate) fn set_value_as_date(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: Option<f64>,
) -> Result<(), InputException> {
    let type_state = type_state(input);

    // On setting, if the valueAsDate attribute does not apply, as defined for the input element's type attribute's
    // current state, then throw an "InvalidStateError" DOMException;
    if !value_as_date_applies(type_state) {
        return Err(InputException::InvalidState("valueAsDate: Invalid input type used"));
    }

    // otherwise if the new value is null or a Date object representing the NaN time value, then set the value of the
    // element to the empty string;
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return set_value(main_thread, input, "");
    };

    // otherwise, run the algorithm to convert a Date object to a string, as defined for that state, on the new value,
    // and set the value of the element to the resulting string.
    set_value(main_thread, input, &convert_date_to_string(type_state, value))
}

/// Fires the cancelable beforeinput event for the user stepping the value of `input` to `value`, and answers whether
/// the stepping goes ahead.
fn before_stepping_by_user_interaction(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    value: ak::Utf16String,
) -> bool {
    let type_state_before_event = type_state(input);
    let mut beforeinput_event = PlatformInputEvent {
        input_type: InputType::InsertText,
        data: value.raw_identity(),
        has_data: true,
        is_composition: false,
        target_range: TargetRange::none(),
        input_type_name: 0,
    };
    // NB: The event stays on the stack while listeners run, which keeps it alive.
    let event = create_beforeinput_event(main_thread, input, &mut beforeinput_event);
    fire_user_input_event(main_thread, event, input).not_canceled
        && is_fully_active(input.document())
        && type_state(input) == type_state_before_event
        && is_mutable(main_thread, input, facts(type_state_before_event))
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup
///
/// `user_interaction` is whether the user steps the value, which fires a beforeinput event first.
pub(crate) fn step_up_or_down(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    is_down: bool,
    n: i32,
    user_interaction: bool,
) -> Result<bool, InputException> {
    let type_state = type_state(input);

    // 1. If the stepDown() and stepUp() methods do not apply, as defined for the input element's type attribute's
    //    current state, then throw an "InvalidStateError" DOMException.
    if !step_up_or_down_applies(type_state) {
        return Err(InputException::InvalidState(if is_down {
            "stepDown(): Invalid input type used"
        } else {
            "stepUp(): Invalid input type used"
        }));
    }

    // 2. If the element has no allowed value step, then throw an "InvalidStateError" DOMException.
    let Some(allowed_value_step) = allowed_value_step(main_thread, input) else {
        return Err(InputException::InvalidState("element has no allowed value step"));
    };

    // 3. If the element has a minimum and a maximum and the minimum is greater than the maximum, then return.
    let maybe_minimum = minimum(main_thread, input);
    let maybe_maximum = maximum(main_thread, input);
    if let (Some(minimum), Some(maximum)) = (maybe_minimum, maybe_maximum)
        && minimum > maximum
    {
        return Ok(false);
    }

    let step_base = step_base(main_thread, input);

    // 4. If the element has a minimum and a maximum and there is no value greater than or equal to the element's
    //    minimum and less than or equal to the element's maximum that, when subtracted from the step base, is an
    //    integral multiple of the allowed value step, then return.
    if let (Some(minimum), Some(maximum)) = (maybe_minimum, maybe_maximum)
        && ((minimum - step_base) / allowed_value_step).ceil() > ((maximum - step_base) / allowed_value_step).floor()
    {
        return Ok(false);
    }

    // 5. If applying the algorithm to convert a string to a number to the string given by the element's value does
    //    not result in an error, then let value be the result of that algorithm. Otherwise, let value be zero.
    let input_value = value(input);
    let input_value = input_value.to_utf16();
    let maybe_value = convert_string_to_number(type_state, &input_value);
    let mut value = maybe_value.unwrap_or(0.0);

    // 6. Let valueBeforeStepping be value.
    let value_before_stepping = value;

    // 7. If value subtracted from the step base is not an integral multiple of the allowed value step, then set value
    //    to the nearest value that, when subtracted from the step base, is an integral multiple of the allowed value
    //    step, and that is less than value if the method invoked was the stepDown() method, and more than value
    //    otherwise.
    // INTEROP: In number and range inputs all three engines count alignment as the first
    //          step and apply the remaining steps in the requested direction.
    let is_numeric = matches!(type_state, INPUT_TYPE_STATE_NUMBER | INPUT_TYPE_STATE_RANGE);
    let (is_down, mut remaining_steps) = if is_numeric && n < 0 {
        (!is_down, -i64::from(n))
    } else {
        (is_down, i64::from(n))
    };
    let mut exact_value = None;
    if let Some(integers) = IntegerStep::for_input(
        main_thread,
        input,
        Some(&input_value),
        value,
        step_base,
        allowed_value_step,
    ) {
        let mut result = integers.stepped(remaining_steps, is_down);
        let step = i128::from(integers.step);
        let base = i128::from(integers.base);
        if let Some(minimum) = maybe_minimum {
            let lower = i128::from(integers.minimum(minimum));
            result = result.max(lower + (base - lower).rem_euclid(step));
        }
        if let Some(maximum) = maybe_maximum
            && maximum.abs() < IntegerStep::LIMIT
            && result as f64 >= maximum
        {
            let upper = i128::from(IntegerStep::maximum(main_thread, input, maximum));
            // NB: The two doubles can compare equal on either side of the limit.
            //     A zero count can also leave an off-step value at the maximum.
            if result > upper {
                result = upper - (upper - base).rem_euclid(step);
            }
        }
        // NB: Even when the input and the bound convert to the same double,
        //     clamping must not reverse the direction of a step. When aligning
        //     uses the only step, keep the ordinary number check in step 10.
        let before = i128::from(integers.value);
        if maybe_value.is_some()
            && remaining_steps != 0
            && ((is_down && result > before) || (!is_down && result < before))
            && (remaining_steps != 1 || !integers.has_step_mismatch())
        {
            return Ok(false);
        }
        value = result as f64;
        if result.abs() < 1_000_000_000_000_000_000 {
            exact_value = Some(result);
        }
        remaining_steps = 0;
    } else if is_numeric && remaining_steps == 0 {
        // INTEROP: As in the integer case, only round values very close to a step.
        let nearest = step_candidates(value, step_base, allowed_value_step)[0];
        if (value - nearest).abs() <= fractional_step_tolerance(allowed_value_step) {
            value = nearest;
        }
    } else if type_state == INPUT_TYPE_STATE_RANGE
        && let Some((integers, exponent)) = fractional_range_steps(value, step_base, allowed_value_step)
        && let (Some(minimum), Some(maximum)) = (maybe_minimum, maybe_maximum)
        && let Some(stepped) =
            decimal_range_value(integers.stepped(remaining_steps, is_down), exponent, minimum, maximum)
    {
        // NB: Use the same precision as range sanitization before checking the direction in step 10.
        value = stepped;
        remaining_steps = 0;
    } else if !is_step_aligned(value, step_base, allowed_value_step) {
        remaining_steps = if is_numeric { remaining_steps - 1 } else { 0 };
        let [lower, upper] = step_bounds(value, step_base, allowed_value_step);
        value = if is_down { lower } else { upper };
        // INTEROP: When the adjacent bounds coincide at this precision all three engines
        //          can leave the number unchanged even for multiple steps. For example,
        //          stepping twice from 9007199254741000 with a base of -1 and a step
        //          of 1.5 leaves valueAsNumber unchanged in both directions.
        if lower == upper {
            remaining_steps = 0;
        }
    }

    if remaining_steps != 0 {
        // 2. Let delta be the allowed value step multiplied by n.
        let mut delta = allowed_value_step * remaining_steps as f64;

        // 3. If the method invoked was the stepDown() method, negate delta.
        if is_down {
            delta = -delta;
        }

        // 4. Let value be the result of adding delta to value.
        value += delta;
        // NB: Correct decimal roundoff such as 0.2 + 0.1. Reconstructing an integer sum from
        //     the step index can lose precision even when the sum itself is exact. Range inputs
        //     already snap to the nearest step when setting the value.
        if type_state == INPUT_TYPE_STATE_NUMBER && (step_base.fract() != 0.0 || allowed_value_step.fract() != 0.0) {
            let nearest = step_candidates(value, step_base, allowed_value_step)[0];
            if (nearest - value).abs() < allowed_value_step / 2.0 {
                value = nearest;
            }
        }
    }

    // 8. If the element has a minimum, and value is less than that minimum, then set value to the smallest value that,
    //    when subtracted from the step base, is an integral multiple of the allowed value step, and that is more than
    //    or equal to that minimum.
    if let Some(minimum) = maybe_minimum
        && value < minimum
    {
        value = step_bounds(minimum, step_base, allowed_value_step)[1];
    }

    // 9. If the element has a maximum, and value is greater than that maximum, then set value to the largest value
    //    that, when subtracted from the step base, is an integral multiple of the allowed value step, and that is less
    //    than or equal to that maximum.
    if let Some(maximum) = maybe_maximum
        && value > maximum
    {
        value = step_bounds(maximum, step_base, allowed_value_step)[0];
    }

    // 10. If either the method invoked was the stepDown() method and value is greater than valueBeforeStepping, or the
    //     method invoked was the stepUp() method and value is less than valueBeforeStepping, then return.
    // INTEROP: Browsers only do this when the element's value could be converted to a number, so stepping an element
    //          without a value always gives it one.
    // INTEROP: With a zero count, number and range inputs clamp to their bounds in
    //          either direction, without taking a step.
    if maybe_value.is_some()
        && (!is_numeric || n != 0)
        && ((is_down && value > value_before_stepping) || (!is_down && value < value_before_stepping))
    {
        return Ok(false);
    }

    // 11. Let value as string be the result of running the algorithm to convert a number to a string, as defined for
    //     the input element's type attribute's current state, on value.
    let value_as_string = match exact_value {
        Some(integer) if integer as f64 == value => integer.to_string(),
        _ => convert_number_to_string(type_state, value),
    };

    // INTEROP: When the user steps the value, other engines first fire a cancelable beforeinput event with the new
    //          value, and leave the value alone if that event is canceled or makes the element's node document no
    //          longer fully active.
    //          We also leave it alone if the event changes the element's type or makes it immutable.
    if user_interaction && !before_stepping_by_user_interaction(main_thread, input, string(&value_as_string)) {
        return Ok(false);
    }

    // 12. Set the value of the element to value as string.
    let value_before_setting = self::value(input);
    set_value(main_thread, input, &value_as_string)?;
    Ok(self::value(input) != value_before_setting)
}

/// The number of characters an input element in the Number state is wide: its size attribute, if that is a valid
/// positive number, or else as many as its min, max and step take when written out as they are, or none.
fn number_input_size_in_characters(main_thread: &MainThread<'_>, input: NodeRef) -> Option<u32> {
    if type_state(input) != INPUT_TYPE_STATE_NUMBER {
        return None;
    }
    if let Some(explicit_size) = attribute_units(main_thread, input, ak::fly_string_raw!("size")) {
        let parsed_size = parse_non_negative_integer(&explicit_size);
        if let Some(parsed_size) = parsed_size
            && parsed_size > 0
            && parsed_size <= 2147483647
        {
            return Some(parsed_size);
        }
    }

    let minimum = attribute_units(main_thread, input, ak::fly_string_raw!("min"));
    let maximum = attribute_units(main_thread, input, ak::fly_string_raw!("max"));
    let step = attribute_units(main_thread, input, ak::fly_string_raw!("step"));
    let (Some(minimum), Some(maximum)) = (minimum, maximum) else {
        return None;
    };
    let is_any = |text: &[u16]| {
        text.len() == 3
            && text
                .iter()
                .zip(b"any")
                .all(|(&unit, &letter)| unit < 0x80 && (unit as u8).to_ascii_lowercase() == letter)
    };
    if step.as_deref().is_some_and(is_any) {
        return None;
    }

    // An invalid step, e.g. "garbage", falls back to the default step rather than reading as an exponent form.
    let uses_exponent = |text: &[u16]| {
        is_valid_floating_point_number(text)
            && text
                .iter()
                .any(|&unit| unit == u16::from(b'e') || unit == u16::from(b'E'))
    };
    if uses_exponent(&minimum) || uses_exponent(&maximum) || step.as_deref().is_some_and(uses_exponent) {
        return None;
    }

    let mut integer_columns: u32 = 1;
    let mut fractional_columns: u32 = 0;
    let mut include_number = |mut text: &[u16]| {
        let Some(value) = parse_valid_floating_point_number(text) else {
            return false;
        };
        // Zero takes one column, however it's written, e.g. -0 or 0.000.
        if value == 0.0 {
            return true;
        }

        let negative = text.first() == Some(&u16::from(b'-'));
        if negative {
            text = &text[1..];
        }
        let point = text
            .iter()
            .position(|&unit| unit == u16::from(b'.'))
            .unwrap_or(text.len());
        let leading_zeros = text[..point]
            .iter()
            .take_while(|&&unit| unit == u16::from(b'0'))
            .count();
        let integer = &text[leading_zeros..point];
        let fraction = if point < text.len() { &text[point + 1..] } else { &[] };

        let integer_digits = integer.len().max(1);
        integer_columns = integer_columns.max(integer_digits as u32 + u32::from(negative));
        fractional_columns = fractional_columns.max(fraction.len() as u32);
        true
    };

    if !include_number(&minimum) || !include_number(&maximum) {
        return None;
    }
    if step.as_deref().is_none_or(|step| !include_number(step)) {
        include_number(&[u16::from(b'1')]);
    }
    Some(integer_columns + fractional_columns + u32::from(fractional_columns > 0))
}

/// https://html.spec.whatwg.org/multipage/input.html#the-size-attribute
fn size(main_thread: &MainThread<'_>, input: NodeRef) -> u32 {
    // The size attribute, if specified, must have a value that is a valid non-negative integer greater than zero.
    // The size IDL attribute is limited to only positive numbers and has a default value of 20.
    match non_negative_attribute(as_element(main_thread, input), ak::fly_string_raw!("size")) {
        size @ 1.. => u32::try_from(size).expect("the attribute is limited to 32 bits"),
        _ => 20,
    }
}

/// See [`size`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_size(input: EntryNode<'_>) -> u32 {
    let (main_thread, input) = input.enter();
    size(&main_thread, input)
}

/// The number of characters `input`, an input element, is wide, as number_input_size_in_characters() works it out,
/// or 0 if it has none, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_input_number_size_in_characters(input: EntryNode<'_>) -> u32 {
    let (main_thread, input) = input.enter();
    number_input_size_in_characters(&main_thread, input).unwrap_or(0)
}

/// Where `input`, an input element, is with regard to its range limitations.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputRangeState {
    /// The element has no range limitations.
    NoRangeLimitations,
    /// The element has range limitations, and is suffering from neither an underflow nor an overflow.
    InRange,
    /// The element has range limitations, and is suffering from an underflow or an overflow.
    OutOfRange,
}

/// Where `input`, an input element, is with regard to its range limitations.
/// https://html.spec.whatwg.org/multipage/input.html#have-range-limitations
pub(crate) fn range_state(main_thread: &mut MainThread<'_>, input: NodeRef) -> InputRangeState {
    use crate::html::constraint_validation::{VALIDITY_RANGE_OVERFLOW, VALIDITY_RANGE_UNDERFLOW};

    // If an element has a minimum or a maximum, it has range limitations.
    if !value_as_number_applies(type_state(input))
        || (minimum(main_thread, input).is_none() && maximum(main_thread, input).is_none())
    {
        return InputRangeState::NoRangeLimitations;
    }
    if range_and_step_validity_flags(main_thread, input, VALIDITY_RANGE_UNDERFLOW | VALIDITY_RANGE_OVERFLOW) != 0 {
        InputRangeState::OutOfRange
    } else {
        InputRangeState::InRange
    }
}
