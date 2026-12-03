/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Points in time as AK's `UnixDateTime` has them, so that they cross to C++ and over IPC unchanged.

use std::time::{SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: i64 = 86_400;

const NANOSECONDS_PER_SECOND: i128 = 1_000_000_000;
const NANOSECONDS_PER_MILLISECOND: i128 = 1_000_000;

const fn saturate_to_i64(value: i128) -> i64 {
    if value < i64::MIN as i128 {
        i64::MIN
    } else if value > i64::MAX as i128 {
        i64::MAX
    } else {
        value as i64
    }
}

/// A span of time with nanosecond precision, which may be negative. Arithmetic that leaves the range gives the nearest
/// duration that can be represented.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration {
    // NB: This stays within the range of an AK::Duration, which has 64 bits of whole seconds.
    nanoseconds: i128,
}

impl Duration {
    pub const ZERO: Self = Self { nanoseconds: 0 };
    pub const MIN: Self = Self {
        nanoseconds: i64::MIN as i128 * NANOSECONDS_PER_SECOND,
    };
    pub const MAX: Self = Self {
        nanoseconds: i64::MAX as i128 * NANOSECONDS_PER_SECOND + NANOSECONDS_PER_SECOND - 1,
    };

    const fn from_nanoseconds(nanoseconds: i128) -> Self {
        if nanoseconds < Self::MIN.nanoseconds {
            Self::MIN
        } else if nanoseconds > Self::MAX.nanoseconds {
            Self::MAX
        } else {
            Self { nanoseconds }
        }
    }

    pub const fn from_seconds(seconds: i64) -> Self {
        Self {
            nanoseconds: seconds as i128 * NANOSECONDS_PER_SECOND,
        }
    }

    /// The duration of `seconds` whole seconds, rounded down, and `nanoseconds` past them, which must be less than a
    /// second.
    pub const fn from_parts(seconds: i64, nanoseconds: u32) -> Self {
        assert!(nanoseconds < 1_000_000_000);
        Self {
            nanoseconds: seconds as i128 * NANOSECONDS_PER_SECOND + nanoseconds as i128,
        }
    }

    pub const fn from_milliseconds(milliseconds: i64) -> Self {
        Self {
            nanoseconds: milliseconds as i128 * NANOSECONDS_PER_MILLISECOND,
        }
    }

    /// The whole milliseconds of the duration, rounded towards zero, or the nearest number of them that an i64 holds.
    pub const fn to_milliseconds(self) -> i64 {
        saturate_to_i64(self.nanoseconds / NANOSECONDS_PER_MILLISECOND)
    }

    /// The whole milliseconds of the duration, rounded down, or the nearest number of them that an i64 holds.
    pub const fn to_floored_milliseconds(self) -> i64 {
        saturate_to_i64(self.nanoseconds.div_euclid(NANOSECONDS_PER_MILLISECOND))
    }

    /// The whole seconds of the duration, rounded towards zero.
    pub const fn to_seconds(self) -> i64 {
        (self.nanoseconds / NANOSECONDS_PER_SECOND) as i64
    }

    /// The whole seconds of the duration, rounded down.
    pub const fn to_floored_seconds(self) -> i64 {
        self.nanoseconds.div_euclid(NANOSECONDS_PER_SECOND) as i64
    }

    /// The nanoseconds past the whole seconds of the duration, rounded down.
    pub const fn nanoseconds_within_second(self) -> u32 {
        self.nanoseconds.rem_euclid(NANOSECONDS_PER_SECOND) as u32
    }
}

impl std::ops::Add for Duration {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::from_nanoseconds(self.nanoseconds + other.nanoseconds)
    }
}

impl std::ops::Sub for Duration {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::from_nanoseconds(self.nanoseconds - other.nanoseconds)
    }
}

/// A time as its offset from the Unix epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnixDateTime {
    offset: Duration,
}

impl UnixDateTime {
    /// The earliest time that can be represented.
    pub const EARLIEST: Self = Self { offset: Duration::MIN };

    pub fn now() -> Self {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(offset) => Self::from_parts(
                i64::try_from(offset.as_secs()).unwrap_or(i64::MAX),
                offset.subsec_nanos(),
            ),
            Err(_) => Self::from_seconds_since_epoch(0),
        }
    }

    pub const fn from_seconds_since_epoch(seconds: i64) -> Self {
        Self {
            offset: Duration::from_seconds(seconds),
        }
    }

    /// The time whose offset is `seconds` whole seconds, rounded down, and `nanoseconds` past them, which must be less
    /// than a second.
    pub const fn from_parts(seconds: i64, nanoseconds: u32) -> Self {
        Self {
            offset: Duration::from_parts(seconds, nanoseconds),
        }
    }

    /// The time of a date of the proleptic Gregorian calendar, in UTC. The month and day count from 1.
    pub fn from_unix_time_parts(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Self {
        let seconds =
            days_from_civil(year, month, day) * SECONDS_PER_DAY + i64::from(hour * 3600 + minute * 60 + second);
        Self::from_seconds_since_epoch(seconds)
    }

    pub const fn from_milliseconds_since_epoch(milliseconds: i64) -> Self {
        Self {
            offset: Duration::from_milliseconds(milliseconds),
        }
    }

    /// The whole milliseconds since the epoch, rounded down, or the nearest number of them that an i64 holds.
    pub const fn milliseconds_since_epoch(self) -> i64 {
        self.offset.to_floored_milliseconds()
    }

    /// The whole seconds since the epoch, rounded down.
    pub const fn seconds_since_epoch(self) -> i64 {
        self.offset.to_floored_seconds()
    }

    pub const fn nanoseconds_within_second(self) -> u32 {
        self.offset.nanoseconds_within_second()
    }

    /// This time moved by a number of seconds, or the nearest time that can be represented.
    #[must_use]
    pub fn saturating_add_seconds(self, seconds: i64) -> Self {
        self + Duration::from_seconds(seconds)
    }
}

impl std::ops::Add<Duration> for UnixDateTime {
    type Output = Self;

    fn add(self, duration: Duration) -> Self {
        Self {
            offset: self.offset + duration,
        }
    }
}

impl std::ops::Sub for UnixDateTime {
    type Output = Duration;

    fn sub(self, other: Self) -> Duration {
        self.offset - other.offset
    }
}

pub const fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The number of days of a month, which counts from 1.
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The number of days from the Unix epoch to a date of the proleptic Gregorian calendar. The month and day count
/// from 1.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    // NB: Years are counted from March, so that the leap day is the last day of a year.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_from_march = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_to_times() {
        let seconds = |year, month, day, hour, minute, second| {
            UnixDateTime::from_unix_time_parts(year, month, day, hour, minute, second).seconds_since_epoch()
        };
        assert_eq!(seconds(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(seconds(1969, 12, 31, 23, 59, 59), -1);
        assert_eq!(seconds(2000, 2, 29, 12, 0, 0), 951_825_600);
        assert_eq!(seconds(2026, 12, 3, 1, 2, 3), 1_796_259_723);
        assert_eq!(seconds(1601, 1, 1, 0, 0, 0), -11_644_473_600);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2023, 11), 30);
    }

    #[test]
    fn adding_seconds_saturates() {
        let time = UnixDateTime::from_parts(10, 5);
        assert_eq!(time.saturating_add_seconds(5), UnixDateTime::from_parts(15, 5));
        assert_eq!(
            UnixDateTime::from_parts(-10, 5).saturating_add_seconds(i64::MIN),
            UnixDateTime::EARLIEST
        );
        assert_eq!(
            time.saturating_add_seconds(i64::MAX),
            UnixDateTime::from_parts(i64::MAX, 999_999_999)
        );
        assert!(UnixDateTime::EARLIEST < UnixDateTime::from_seconds_since_epoch(i64::MIN + 1));
    }

    #[test]
    fn durations() {
        assert_eq!(Duration::from_parts(-3, 200_000_000).to_seconds(), -2);
        assert_eq!(Duration::from_parts(-3, 200_000_000).to_floored_seconds(), -3);
        assert_eq!(Duration::from_parts(2, 800_000_000).to_seconds(), 2);
        assert_eq!(Duration::MAX + Duration::from_seconds(1), Duration::MAX);
        assert_eq!(Duration::MIN - Duration::from_seconds(1), Duration::MIN);
        assert_eq!(Duration::ZERO - Duration::MIN, Duration::MAX);
        assert_eq!(
            UnixDateTime::from_parts(10, 5) - UnixDateTime::from_parts(12, 0),
            Duration::from_parts(-2, 5)
        );
    }
}
