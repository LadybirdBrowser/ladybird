/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt;
use std::mem::{align_of, offset_of, size_of};
use std::ops::{Add, AddAssign, Sub, SubAssign};

const NANOSECONDS_PER_SECOND: u32 = 1_000_000_000;
const NANOSECONDS_PER_MILLISECOND: u32 = 1_000_000;
const NANOSECONDS_PER_MICROSECOND: u32 = 1_000;
const MILLISECONDS_PER_SECOND: i64 = 1_000;
const MICROSECONDS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_MINUTE: i64 = 60;

pub const fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

// Month and day start at 1. Month must be >= 1 and <= 12.
// The return value is 0-indexed, that is 0 is Sunday, 1 is Monday, etc.
// Day may be negative or larger than the number of days
// in the given month.
pub fn day_of_week(mut year: i64, month: u32, day: i64) -> u32 {
    assert!((1..=12).contains(&month));
    const SEEK_TABLE: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    if month < 3 {
        year -= 1;
    }

    let days = year + floor_div_by::<4>(year) - floor_div_by::<100>(year)
        + floor_div_by::<400>(year)
        + SEEK_TABLE[(month - 1) as usize]
        + day;
    days.rem_euclid(7) as u32
}

// Month and day start at 1. Month must be >= 1 and <= 12.
// The return value is 0-indexed, that is Jan 1 is day 0.
// Day may be negative or larger than the number of days
// in the given month. If day is negative enough, the result
// can be negative.
pub fn day_of_year(year: i64, month: u32, day: i64) -> i64 {
    if !(1..=12).contains(&month) {
        return 0;
    }

    const SEEK_TABLE: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let mut day_of_year = SEEK_TABLE[(month - 1) as usize] + day - 1;

    if is_leap_year(year) && month >= 3 {
        day_of_year += 1;
    }

    day_of_year
}

// Month starts at 1. Month must be >= 1 and <= 12.
pub fn days_in_month(year: i64, month: u32) -> u8 {
    assert!((1..=12).contains(&month));
    if month == 2 {
        return if is_leap_year(year) { 29 } else { 28 };
    }

    let is_long_month =
        month == 1 || month == 3 || month == 5 || month == 7 || month == 8 || month == 10 || month == 12;
    if is_long_month { 31 } else { 30 }
}

pub const fn days_in_year(year: i64) -> u32 {
    365 + if is_leap_year(year) { 1 } else { 0 }
}

pub fn iso8061_weeks_in_year(year: i64) -> u32 {
    if day_of_week(year, 12, 31) == 4 || day_of_week(year - 1, 12, 31) == 3 {
        53
    } else {
        52
    }
}

// Integer division rounding towards negative infinity.
// TODO: This feels like there should be an easier way to do this.
const fn floor_div_by<const DIVISOR: i64>(dividend: i64) -> i64 {
    const { assert!(DIVISOR > 1) };
    let is_negative = dividend < 0;
    (dividend + is_negative as i64) / DIVISOR - is_negative as i64
}

// Counts how many integers n are in the interval [begin, end) with n % positive_mod == 0.
// NOTE: "end" is not considered to be part of the range, hence "[begin, end)".
const fn mod_zeros_in_range<const POSITIVE_MOD: i64>(begin: i64, end: i64) -> i64 {
    floor_div_by::<POSITIVE_MOD>(end - 1) - floor_div_by::<POSITIVE_MOD>(begin - 1)
}

pub const fn years_to_days_since_epoch(year: i64) -> i64 {
    let (begin_year, end_year, leap_sign) = if year < 1970 { (year, 1970, -1) } else { (1970, year, 1) };
    // This duplicates the logic of 'is_leap_year', with the advantage of not needing any loops.
    // Given that the definition of leap years is not expected to change, this should be a good trade-off.
    let days = 365 * (year - 1970);
    let mut extra_leap_days = 0;
    extra_leap_days += mod_zeros_in_range::<4>(begin_year, end_year);
    extra_leap_days -= mod_zeros_in_range::<100>(begin_year, end_year);
    extra_leap_days += mod_zeros_in_range::<400>(begin_year, end_year);
    days + extra_leap_days * leap_sign
}

pub fn days_since_epoch(year: i64, month: u32, day: i64) -> i64 {
    years_to_days_since_epoch(year) + day_of_year(year, month, day)
}

pub fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u8;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u8;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

// Minimum: -(2**63) seconds, 0 nanoseconds
// Maximum: 2**63-1 seconds, 999'999'999 nanoseconds
// If any operation would over- or underflow, the closest legal value is returned instead.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration {
    seconds: i64,
    // Always less than 1'000'000'000
    nanoseconds: u32,
}

const _: () = assert!(size_of::<Duration>() == 16);
const _: () = assert!(align_of::<Duration>() == 8);
const _: () = assert!(offset_of!(Duration, seconds) == 0);
const _: () = assert!(offset_of!(Duration, nanoseconds) == 8);

impl Duration {
    pub(crate) const fn from_floored_seconds_and_nanoseconds(seconds: i64, nanoseconds: u32) -> Self {
        debug_assert!(nanoseconds < NANOSECONDS_PER_SECOND);
        Self { seconds, nanoseconds }
    }

    const fn from_saturated_nanoseconds(nanoseconds: i128) -> Self {
        let seconds = nanoseconds.div_euclid(NANOSECONDS_PER_SECOND as i128);
        if seconds < i64::MIN as i128 {
            return Self::min();
        }
        if seconds > i64::MAX as i128 {
            return Self::max();
        }
        let nanoseconds = nanoseconds.rem_euclid(NANOSECONDS_PER_SECOND as i128) as u32;
        Self::from_floored_seconds_and_nanoseconds(seconds as i64, nanoseconds)
    }

    pub const fn nanoseconds_within_second(self) -> u32 {
        self.nanoseconds
    }

    pub const fn zero() -> Self {
        Self::from_floored_seconds_and_nanoseconds(0, 0)
    }

    pub const fn min() -> Self {
        Self::from_floored_seconds_and_nanoseconds(i64::MIN, 0)
    }

    pub const fn max() -> Self {
        Self::from_floored_seconds_and_nanoseconds(i64::MAX, NANOSECONDS_PER_SECOND - 1)
    }

    pub const fn from_seconds(seconds: i64) -> Self {
        Self::from_floored_seconds_and_nanoseconds(seconds, 0)
    }

    pub const fn from_milliseconds(milliseconds: i64) -> Self {
        let seconds = milliseconds.div_euclid(MILLISECONDS_PER_SECOND);
        let milliseconds = milliseconds.rem_euclid(MILLISECONDS_PER_SECOND) as u32;
        Self::from_floored_seconds_and_nanoseconds(seconds, milliseconds * NANOSECONDS_PER_MILLISECOND)
    }

    pub const fn from_microseconds(microseconds: i64) -> Self {
        let seconds = microseconds.div_euclid(MICROSECONDS_PER_SECOND);
        let microseconds = microseconds.rem_euclid(MICROSECONDS_PER_SECOND) as u32;
        Self::from_floored_seconds_and_nanoseconds(seconds, microseconds * NANOSECONDS_PER_MICROSECOND)
    }

    pub const fn from_nanoseconds(nanoseconds: i64) -> Self {
        let seconds = nanoseconds.div_euclid(NANOSECONDS_PER_SECOND as i64);
        let nanoseconds = nanoseconds.rem_euclid(NANOSECONDS_PER_SECOND as i64) as u32;
        Self::from_floored_seconds_and_nanoseconds(seconds, nanoseconds)
    }

    pub fn from_seconds_f64(seconds: f64) -> Self {
        assert!(!seconds.is_nan(), "Converting float NaN seconds");
        if seconds >= i64::MAX as f64 {
            return Self::from_seconds(i64::MAX);
        }
        if seconds <= i64::MIN as f64 {
            return Self::from_seconds(i64::MIN);
        }
        let mut integer_seconds = seconds as i64;
        if integer_seconds as f64 > seconds {
            integer_seconds -= 1;
        }

        let fractional_nanoseconds = (seconds - integer_seconds as f64) * 1_000_000_000.0;
        let mut integer_nanoseconds = fractional_nanoseconds as u32;
        if fractional_nanoseconds - f64::from(integer_nanoseconds) >= 0.5 {
            integer_nanoseconds += 1;
        }
        if integer_nanoseconds == NANOSECONDS_PER_SECOND {
            integer_seconds += 1;
            integer_nanoseconds = 0;
        }
        Self::from_floored_seconds_and_nanoseconds(integer_seconds, integer_nanoseconds)
    }

    // Refuses a nanosecond part of a second or more.
    pub const fn maybe_from_seconds_and_nanoseconds(seconds: i64, nanoseconds: u32) -> Option<Self> {
        if nanoseconds >= NANOSECONDS_PER_SECOND {
            return None;
        }
        Some(Self::from_floored_seconds_and_nanoseconds(seconds, nanoseconds))
    }

    pub fn from_time_units(units: i64, numerator: u32, denominator: u32) -> Self {
        assert_ne!(numerator, 0, "From time units with zero numerator");
        assert_ne!(denominator, 0, "From time units with zero denominator");

        let units_product = i128::from(units) * i128::from(numerator);
        let denominator = i128::from(denominator);
        let mut seconds = units_product.div_euclid(denominator);
        let units_remainder = units_product.rem_euclid(denominator);

        let mut nanoseconds = (units_remainder * i128::from(NANOSECONDS_PER_SECOND) + denominator / 2) / denominator;
        if nanoseconds == i128::from(NANOSECONDS_PER_SECOND) {
            seconds += 1;
            nanoseconds = 0;
        }
        Self::saturating_from_floored_seconds_and_nanoseconds(seconds, nanoseconds as u32)
    }

    #[must_use]
    pub fn scaled_by(self, numerator: u32, denominator: u32) -> Self {
        assert_ne!(denominator, 0, "Scaled by with zero denominator");

        if numerator == 0 {
            return Self::zero();
        }
        if numerator == denominator {
            return self;
        }

        let seconds_product = i128::from(self.seconds) * i128::from(numerator);
        let denominator = i128::from(denominator);
        let seconds = seconds_product.div_euclid(denominator);
        let seconds_remainder = seconds_product.rem_euclid(denominator);

        let mut numerator_nanoseconds = seconds_remainder * i128::from(NANOSECONDS_PER_SECOND);
        numerator_nanoseconds += i128::from(self.nanoseconds) * i128::from(numerator);
        let total_nanoseconds = (numerator_nanoseconds + denominator / 2) / denominator;

        let extra_seconds = total_nanoseconds / i128::from(NANOSECONDS_PER_SECOND);
        let nanoseconds = total_nanoseconds % i128::from(NANOSECONDS_PER_SECOND);
        Self::saturating_from_floored_seconds_and_nanoseconds(seconds + extra_seconds, nanoseconds as u32)
    }

    fn saturating_from_floored_seconds_and_nanoseconds(seconds: i128, nanoseconds: u32) -> Self {
        if seconds > i128::from(i64::MAX) {
            return Self::max();
        }
        if seconds < i128::from(i64::MIN) {
            return Self::min();
        }
        Self::from_floored_seconds_and_nanoseconds(seconds as i64, nanoseconds)
    }

    pub fn to_time_units(self, numerator: u32, denominator: u32) -> i64 {
        assert_ne!(numerator, 0, "To time units with zero numerator");
        assert_ne!(denominator, 0, "To time units with zero denominator");

        // Flooring the seconds keeps the fraction non-negative, so rounding it half up also rounds negative values up.
        let mut whole_numerators = self.seconds.div_euclid(i64::from(numerator));
        let seconds_remainder = self.seconds.rem_euclid(i64::from(numerator));

        let remainder_product = seconds_remainder as u64 * u64::from(denominator);
        let remainder_units = remainder_product / u64::from(numerator);
        let fraction_nanosecond_dividend = (remainder_product % u64::from(numerator))
            * u64::from(NANOSECONDS_PER_SECOND)
            + u64::from(self.nanoseconds) * u64::from(denominator);
        let nanosecond_divisor = u64::from(numerator) * u64::from(NANOSECONDS_PER_SECOND);
        let rounded_fraction_units = (fraction_nanosecond_dividend + nanosecond_divisor / 2) / nanosecond_divisor;
        let mut fraction_units = (remainder_units + rounded_fraction_units) as i64;

        // Borrow one whole numerator's worth of units, so that a result just above the minimum does not overflow.
        if whole_numerators < 0 {
            whole_numerators += 1;
            fraction_units -= i64::from(denominator);
        }
        let Some(whole_units) = whole_numerators.checked_mul(i64::from(denominator)) else {
            return if whole_numerators < 0 { i64::MIN } else { i64::MAX };
        };
        whole_units.saturating_add(fraction_units)
    }

    const fn to_saturated_units(self, units_per_second: i64, units_within_second: i64) -> i64 {
        // Drop one second from negative durations so that the multiplication can't overflow before the remainder is
        // added.
        let (seconds, dropped_units, saturated_units) = if self.seconds < 0 {
            (self.seconds + 1, units_per_second, i64::MIN)
        } else {
            (self.seconds, 0, i64::MAX)
        };
        let Some(units) = seconds.checked_mul(units_per_second) else {
            return saturated_units;
        };
        let Some(units) = units.checked_add(units_within_second) else {
            return saturated_units;
        };
        // We dropped one second previously, put it back in now that we have handled the rounding.
        let Some(units) = units.checked_sub(dropped_units) else {
            return saturated_units;
        };
        units
    }

    const fn truncated_units_within_second(self, nanoseconds_per_unit: u32) -> i64 {
        let mut units = self.nanoseconds / nanoseconds_per_unit;
        if self.seconds < 0 && !self.nanoseconds.is_multiple_of(nanoseconds_per_unit) {
            units += 1;
        }
        units as i64
    }

    // Truncates towards zero (2.8s to 2s, -2.8s to -2s).
    pub const fn to_seconds(self) -> i64 {
        if self.seconds < 0 && self.nanoseconds != 0 {
            // Since seconds is negative, adding 1 can't possibly overflow
            return self.seconds + 1;
        }
        self.seconds
    }

    pub const fn to_milliseconds(self) -> i64 {
        let milliseconds_within_second = self.truncated_units_within_second(NANOSECONDS_PER_MILLISECOND);
        self.to_saturated_units(MILLISECONDS_PER_SECOND, milliseconds_within_second)
    }

    pub const fn to_microseconds(self) -> i64 {
        let microseconds_within_second = self.truncated_units_within_second(NANOSECONDS_PER_MICROSECOND);
        self.to_saturated_units(MICROSECONDS_PER_SECOND, microseconds_within_second)
    }

    pub const fn to_nanoseconds(self) -> i64 {
        self.to_saturated_units(NANOSECONDS_PER_SECOND as i64, self.nanoseconds as i64)
    }

    // Rounds towards -inf (2.8s to 2s, -2.3s to -3s).
    pub const fn to_floored_seconds(self) -> i64 {
        self.seconds
    }

    pub const fn to_floored_milliseconds(self) -> i64 {
        let milliseconds_within_second = self.nanoseconds / NANOSECONDS_PER_MILLISECOND;
        self.to_saturated_units(MILLISECONDS_PER_SECOND, milliseconds_within_second as i64)
    }

    // Rounds towards +inf (2.3s to 3s, -2.8s to -2s).
    pub const fn to_ceiled_milliseconds(self) -> i64 {
        let milliseconds_within_second = self.nanoseconds.div_ceil(NANOSECONDS_PER_MILLISECOND);
        self.to_saturated_units(MILLISECONDS_PER_SECOND, milliseconds_within_second as i64)
    }

    pub fn to_seconds_f64(self) -> f64 {
        self.seconds as f64 + (f64::from(self.nanoseconds) / 1_000_000_000.0)
    }

    pub fn to_std_duration(self) -> std::time::Duration {
        std::time::Duration::from_nanos(u64::try_from(self.to_nanoseconds()).unwrap_or(0))
    }

    pub const fn is_zero(self) -> bool {
        self.seconds == 0 && self.nanoseconds == 0
    }

    pub const fn is_negative(self) -> bool {
        self.seconds < 0
    }
}

impl Add for Duration {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        let mut new_nanoseconds = self.nanoseconds + other.nanoseconds;
        let extra_seconds = new_nanoseconds / NANOSECONDS_PER_SECOND;
        new_nanoseconds %= NANOSECONDS_PER_SECOND;

        let mut this_seconds = self.seconds;
        let mut other_seconds = other.seconds;
        // We would like to just add "this_seconds + other_seconds + extra_seconds".
        // However, computing this naively may overflow even though the result is in-bounds.
        // Example in 8-bit: (-127) + (-2) + (+1) = (-128), which fits in an i8.
        // Example in 8-bit, the other way around: (-2) + (127) + (+1) = 126.
        // So we do something more sophisticated:
        if extra_seconds != 0 {
            if this_seconds != i64::MAX {
                this_seconds += 1;
            } else if other_seconds != i64::MAX {
                other_seconds += 1;
            } else {
                // If *both* are i64::MAX, then adding them will overflow in any case.
                return Self::max();
            }
        }

        let Some(new_seconds) = this_seconds.checked_add(other_seconds) else {
            return if other_seconds > 0 { Self::max() } else { Self::min() };
        };
        Self::from_floored_seconds_and_nanoseconds(new_seconds, new_nanoseconds)
    }
}

impl AddAssign for Duration {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sub for Duration {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        if other.nanoseconds != 0 {
            let negated_other =
                Self::from_floored_seconds_and_nanoseconds(!other.seconds, NANOSECONDS_PER_SECOND - other.nanoseconds);
            return self + negated_other;
        }

        if other.seconds != i64::MIN {
            return self + Self::from_seconds(-other.seconds);
        }

        // Only remaining case: We want to subtract i64::MIN seconds,
        // i.e. add a very large number.

        if self.seconds >= 0 {
            return Self::max();
        }
        Self::from_floored_seconds_and_nanoseconds(self.seconds - i64::MIN, self.nanoseconds)
    }
}

impl SubAssign for Duration {
    fn sub_assign(&mut self, other: Self) {
        *self = *self - other;
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const NANOSECONDS_LENGTH: usize = 9;

        let align = formatter.align().unwrap_or(fmt::Alignment::Right);
        let sign_is_always_shown = formatter.sign_plus();
        let align_width = formatter.width().unwrap_or(0);
        let fill = formatter.fill();

        let is_negative = self.is_negative();
        let mut seconds = self.to_floored_seconds().unsigned_abs();
        let mut nanoseconds = self.nanoseconds_within_second();
        if is_negative && nanoseconds > 0 {
            seconds -= 1;
            nanoseconds = 1_000_000_000 - nanoseconds;
        }

        let mut integer_width = 1;
        let mut remaining_seconds = seconds / 10;
        while remaining_seconds != 0 {
            remaining_seconds /= 10;
            integer_width += 1;
        }
        if sign_is_always_shown {
            integer_width += 1;
        }

        let mut precision = 0;
        let mut nanoseconds_to_precision = u64::from(nanoseconds);
        if let Some(requested_precision) = formatter.precision() {
            precision = requested_precision.min(NANOSECONDS_LENGTH);
            for _ in precision..NANOSECONDS_LENGTH {
                nanoseconds_to_precision /= 10;
            }
        } else if nanoseconds_to_precision != 0 {
            let mut trailing_zeroes = 0;
            while nanoseconds_to_precision % 10 == 0 {
                nanoseconds_to_precision /= 10;
                trailing_zeroes += 1;
            }
            precision = NANOSECONDS_LENGTH - trailing_zeroes;
        }

        let mut non_integer_width = 0;
        if precision != 0 {
            non_integer_width = precision + 1;
        }
        if formatter.alternate() {
            non_integer_width += 1;
        }

        let total_width = integer_width + non_integer_width;

        let integer_align_width = match align {
            fmt::Alignment::Right => align_width.saturating_sub(non_integer_width),
            fmt::Alignment::Center => integer_width + align_width.saturating_sub(total_width) / 2,
            fmt::Alignment::Left => 0,
        };
        write_right_aligned_seconds(
            formatter,
            seconds,
            integer_align_width,
            fill,
            sign_is_always_shown,
            is_negative,
        )?;

        if nanoseconds_to_precision != 0 {
            write!(formatter, ".{nanoseconds_to_precision:0precision$}")?;
            if let Some(requested_precision) = formatter.precision()
                && requested_precision > NANOSECONDS_LENGTH
            {
                write_repeated(formatter, '0', requested_precision - NANOSECONDS_LENGTH)?;
            }
        }

        if formatter.alternate() {
            formatter.write_str("s")?;
        }

        if align_width > 0 && align != fmt::Alignment::Right {
            let padding_width = align_width.saturating_sub(integer_width.max(integer_align_width) + non_integer_width);
            write_repeated(formatter, fill, padding_width)?;
        }

        Ok(())
    }
}

fn write_repeated(formatter: &mut fmt::Formatter<'_>, character: char, count: usize) -> fmt::Result {
    for _ in 0..count {
        fmt::Write::write_char(formatter, character)?;
    }
    Ok(())
}

fn write_right_aligned_seconds(
    formatter: &mut fmt::Formatter<'_>,
    seconds: u64,
    minimum_width: usize,
    fill: char,
    sign_is_always_shown: bool,
    is_negative: bool,
) -> fmt::Result {
    let zero_pad = formatter.sign_aware_zero_pad();
    let digits = seconds.to_string();

    let mut used_by_prefix = 0;
    if !zero_pad && (is_negative || sign_is_always_shown) {
        used_by_prefix = 1;
    }
    let used_by_field = used_by_prefix + digits.len();
    let used_by_padding = used_by_field.max(minimum_width) - used_by_field;

    let prefix = if is_negative {
        "-"
    } else if sign_is_always_shown {
        "+"
    } else {
        ""
    };

    if zero_pad {
        formatter.write_str(prefix)?;
        write_repeated(formatter, '0', used_by_padding)?;
    } else {
        write_repeated(formatter, fill, used_by_padding)?;
        formatter.write_str(prefix)?;
    }
    formatter.write_str(&digits)
}

// Monotonic time represents time returned from the CLOCK_MONOTONIC clock, which has an arbitrary fixed reference point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MonotonicTime {
    offset: Duration,
}

impl MonotonicTime {
    pub fn now() -> Self {
        Self {
            offset: clock::monotonic(),
        }
    }

    pub fn now_coarse() -> Self {
        Self {
            offset: clock::monotonic_coarse(),
        }
    }

    pub const fn from_nanoseconds(nanoseconds: i64) -> Self {
        Self {
            offset: Duration::from_nanoseconds(nanoseconds),
        }
    }

    // Never returns a point in the future, since fractions are rounded towards -inf.
    pub const fn seconds(self) -> i64 {
        self.offset.to_floored_seconds()
    }

    pub const fn milliseconds(self) -> i64 {
        self.offset.to_floored_milliseconds()
    }

    pub const fn nanoseconds(self) -> i64 {
        self.offset.to_nanoseconds()
    }

    pub const fn nanoseconds_within_second(self) -> i64 {
        self.offset.nanoseconds_within_second() as i64
    }

    pub fn to_seconds_f64(self) -> f64 {
        self.offset.to_seconds_f64()
    }
}

impl Add<Duration> for MonotonicTime {
    type Output = Self;

    fn add(self, duration: Duration) -> Self {
        Self {
            offset: self.offset + duration,
        }
    }
}

impl AddAssign<Duration> for MonotonicTime {
    fn add_assign(&mut self, duration: Duration) {
        self.offset += duration;
    }
}

impl Sub<Duration> for MonotonicTime {
    type Output = Self;

    fn sub(self, duration: Duration) -> Self {
        Self {
            offset: self.offset - duration,
        }
    }
}

impl Sub for MonotonicTime {
    type Output = Duration;

    fn sub(self, other: Self) -> Duration {
        self.offset - other.offset
    }
}

// Naive UNIX time, representing an offset from 1970-01-01 00:00:00Z, without accounting for UTC leap seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnixDateTime {
    offset: Duration,
}

impl UnixDateTime {
    pub fn now() -> Self {
        Self {
            offset: clock::realtime(),
        }
    }

    pub const fn epoch() -> Self {
        Self {
            offset: Duration::zero(),
        }
    }

    // Earliest and latest representable UNIX timestamps.
    pub const fn earliest() -> Self {
        Self {
            offset: Duration::min(),
        }
    }

    pub const fn latest() -> Self {
        Self {
            offset: Duration::max(),
        }
    }

    // Creates UNIX time from a unix timestamp.
    // Note that the returned time is probably not equivalent to the same timestamp in UTC time, since UNIX time does not observe leap seconds.
    pub fn from_unix_time_parts(
        year: i64,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        millisecond: u16,
    ) -> Self {
        let days = days_since_epoch(year, u32::from(month), i64::from(day));
        // With year=2'147'483'648, we can end up with days=569'603'931'504.
        // Expressing that in milliseconds would require more than 64 bits,
        // so we must choose seconds here, and not milliseconds.
        let mut seconds_since_epoch = days * SECONDS_PER_DAY;

        seconds_since_epoch += i64::from(hour) * SECONDS_PER_HOUR;
        seconds_since_epoch += i64::from(minute) * SECONDS_PER_MINUTE;
        seconds_since_epoch += i64::from(second);
        Self::from_seconds_since_epoch(seconds_since_epoch) + Duration::from_milliseconds(i64::from(millisecond))
    }

    pub const fn from_seconds_since_epoch(seconds: i64) -> Self {
        Self {
            offset: Duration::from_seconds(seconds),
        }
    }

    pub const fn from_milliseconds_since_epoch(milliseconds: i64) -> Self {
        Self {
            offset: Duration::from_milliseconds(milliseconds),
        }
    }

    pub const fn from_nanoseconds_since_epoch(nanoseconds: i64) -> Self {
        Self {
            offset: Duration::from_nanoseconds(nanoseconds),
        }
    }

    pub const fn offset_to_epoch(self) -> Duration {
        self.offset
    }

    // Never returns a point after this UnixDateTime, since fractions are rounded towards -inf.
    pub const fn seconds_since_epoch(self) -> i64 {
        self.offset.to_floored_seconds()
    }

    pub const fn milliseconds_since_epoch(self) -> i64 {
        self.offset.to_floored_milliseconds()
    }

    pub const fn nanoseconds_since_epoch(self) -> i64 {
        self.offset.to_nanoseconds()
    }

    pub fn to_seconds_f64(self) -> f64 {
        self.offset.to_seconds_f64()
    }
}

impl Add<Duration> for UnixDateTime {
    type Output = Self;

    fn add(self, duration: Duration) -> Self {
        Self {
            offset: self.offset + duration,
        }
    }
}

impl AddAssign<Duration> for UnixDateTime {
    fn add_assign(&mut self, duration: Duration) {
        self.offset += duration;
    }
}

impl Sub<Duration> for UnixDateTime {
    type Output = Self;

    fn sub(self, duration: Duration) -> Self {
        Self {
            offset: self.offset - duration,
        }
    }
}

impl SubAssign<Duration> for UnixDateTime {
    fn sub_assign(&mut self, duration: Duration) {
        self.offset -= duration;
    }
}

impl Sub for UnixDateTime {
    type Output = Duration;

    fn sub(self, other: Self) -> Duration {
        self.offset - other.offset
    }
}

#[cfg(unix)]
mod clock {
    use super::{Duration, NANOSECONDS_PER_SECOND};

    fn read(clock: libc::clockid_t) -> Duration {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: now is a local that the call writes to.
        unsafe { libc::clock_gettime(clock, &raw mut now) };
        let nanoseconds = i128::from(now.tv_sec) * i128::from(NANOSECONDS_PER_SECOND) + i128::from(now.tv_nsec);
        Duration::from_saturated_nanoseconds(nanoseconds)
    }

    pub(super) fn monotonic() -> Duration {
        read(libc::CLOCK_MONOTONIC)
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
    pub(super) fn monotonic_coarse() -> Duration {
        read(libc::CLOCK_MONOTONIC_COARSE)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd")))]
    pub(super) fn monotonic_coarse() -> Duration {
        monotonic()
    }

    pub(super) fn realtime() -> Duration {
        read(libc::CLOCK_REALTIME)
    }
}

#[cfg(windows)]
mod clock {
    use super::Duration;
    use std::sync::LazyLock;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(count: *mut i64) -> i32;
        fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
    }

    pub(super) fn monotonic() -> Duration {
        static TICKS_PER_NANOSECOND: LazyLock<f64> = LazyLock::new(|| {
            let mut ticks_per_second = 0;
            // SAFETY: ticks_per_second is a local that the call writes to.
            unsafe { QueryPerformanceFrequency(&raw mut ticks_per_second) };
            assert_ne!(ticks_per_second, 0);
            ticks_per_second as f64 / 1_000_000_000.0
        });
        let mut now = 0;
        // SAFETY: now is a local that the call writes to.
        unsafe { QueryPerformanceCounter(&raw mut now) };
        Duration::from_nanoseconds((now as f64 / *TICKS_PER_NANOSECOND) as i64)
    }

    pub(super) fn monotonic_coarse() -> Duration {
        monotonic()
    }

    pub(super) fn realtime() -> Duration {
        let nanoseconds_since_epoch = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since_epoch) => i128::try_from(since_epoch.as_nanos()).unwrap_or(i128::MAX),
            Err(error) => -i128::try_from(error.duration().as_nanos()).unwrap_or(i128::MAX),
        };
        Duration::from_saturated_nanoseconds(nanoseconds_since_epoch)
    }
}

#[cfg(test)]
mod tests;
