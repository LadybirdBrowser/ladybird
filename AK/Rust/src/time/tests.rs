/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

// Accepts a nanosecond part outside of [0, 1e9), like AK's Duration::from_timespec().
fn duration(seconds: i64, nanoseconds: i64) -> Duration {
    Duration::from_seconds(seconds) + Duration::from_nanoseconds(nanoseconds)
}

#[track_caller]
fn expect_duration(value: Duration, seconds: i64, nanoseconds: u32) {
    assert_eq!(
        (value.to_floored_seconds(), value.nanoseconds_within_second()),
        (seconds, nanoseconds)
    );
}

#[test]
fn is_sane() {
    let t0 = Duration::from_seconds(0);
    let t2 = Duration::from_seconds(2);
    let t5 = Duration::from_seconds(5);
    let tn3 = Duration::from_seconds(-3);
    assert!(t0 == t0);
    assert!(t2 == t2);
    assert!(t5 == t5);
    assert!(t0 != t2);
    assert!(t2 != tn3);
    assert!(t2 != t5);
    expect_duration(t0, 0, 0);
    expect_duration(t2, 2, 0);
    expect_duration(t5, 5, 0);
    expect_duration(t2 + t5, 7, 0);
    expect_duration(tn3 + t2, -1, 0);
    expect_duration(tn3 + t5, 2, 0);
}

#[test]
fn limits() {
    expect_duration(Duration::min(), i64::MIN, 0);
    expect_duration(Duration::max(), i64::MAX, 999_999_999);
}

#[test]
fn seconds_parsing() {
    expect_duration(Duration::from_seconds(0), 0, 0);
    expect_duration(Duration::from_seconds(42), 42, 0);
    expect_duration(Duration::from_seconds(-1), -1, 0);
    expect_duration(Duration::from_seconds(-0x8000_0000), -0x8000_0000, 0);
    expect_duration(Duration::from_seconds(i64::MIN), i64::MIN, 0);
    expect_duration(Duration::from_seconds(i64::MAX), i64::MAX, 0);
}

#[test]
fn addition() {
    #[track_caller]
    fn expect_addition(s1: i64, ns1: i64, s2: i64, ns2: i64, sr: i64, nsr: u32) {
        expect_duration(duration(s1, ns1) + duration(s2, ns2), sr, nsr);
        expect_duration(duration(s2, ns2) + duration(s1, ns1), sr, nsr);
        let mut t = duration(s1, ns1);
        t += duration(s2, ns2);
        expect_duration(t, sr, nsr);
    }

    expect_addition(11, 123_456_789, 22, 900_000_000, 34, 23_456_789);

    expect_addition(0, 0, i64::MAX, 999_999_998, i64::MAX, 999_999_998);
    expect_addition(0, 1, i64::MAX, 999_999_998, i64::MAX, 999_999_999);
    expect_addition(0, 2, i64::MAX, 999_999_998, i64::MAX, 999_999_999);

    expect_addition(0x80, 40, 0x7fff_ffff_ffff_ff7f, 999_999_958, i64::MAX, 999_999_998);
    expect_addition(0x80, 41, 0x7fff_ffff_ffff_ff7f, 999_999_958, i64::MAX, 999_999_999);
    expect_addition(0x80, 42, 0x7fff_ffff_ffff_ff7f, 999_999_958, i64::MAX, 999_999_999);

    expect_addition(-2, 5, -3, 7, -5, 12);
    expect_addition(-2, 999_999_995, -3, 999_999_997, -4, 999_999_992);

    expect_addition(-0x7fff_ffff_ffff_ffff, 999_999_995, -1, 6, -0x7fff_ffff_ffff_ffff, 1);
    expect_addition(-0x7fff_ffff_ffff_ffff, 999_999_995, -2, 6, i64::MIN, 1);
    expect_addition(-0x7fff_ffff_ffff_ffff, 999_999_995, -2, 5, i64::MIN, 0);
    expect_addition(-0x7fff_ffff_ffff_ffff, 999_999_995, -2, 4, i64::MIN, 0);

    expect_addition(i64::MIN, 999_999_995, i64::MAX, 4, -1, 999_999_999);
    expect_addition(i64::MIN, 999_999_995, i64::MAX, 5, 0, 0);
    expect_addition(i64::MIN, 999_999_995, i64::MAX, 6, 0, 1);
}

#[test]
fn subtraction() {
    #[track_caller]
    fn expect_subtraction(s1: i64, ns1: i64, s2: i64, ns2: i64, sr: i64, nsr: u32) {
        expect_duration(duration(s1, ns1) - duration(s2, ns2), sr, nsr);
        let mut t = duration(s1, ns1);
        t -= duration(s2, ns2);
        expect_duration(t, sr, nsr);
    }

    expect_subtraction(5, 0, 3, 0, 2, 0);
    expect_subtraction(0, 0, 0, 0, 0, 0);
    expect_subtraction(0, 5, 0, 3, 0, 2);
    expect_subtraction(i64::MAX, 999_999_999, 8, 123, 0x7fff_ffff_ffff_fff7, 999_999_876);

    expect_subtraction(1, 0, 0, 999_999_999, 0, 1);
    expect_subtraction(i64::MAX, 0, 1, 999_999_999, 0x7fff_ffff_ffff_fffd, 1);

    expect_subtraction(3, 0, 5, 0, -2, 0);
    expect_subtraction(0, 3, 0, 5, -1, 999_999_998);
    expect_subtraction(0, 0, i64::MAX, 999_999_999, i64::MIN, 1);
    expect_subtraction(0, 0, i64::MIN, 0, i64::MAX, 999_999_999);
    expect_subtraction(-1, 999_999_999, i64::MIN, 0, i64::MAX, 999_999_999);
    expect_subtraction(-1, 999_999_998, i64::MIN, 0, i64::MAX, 999_999_998);

    expect_subtraction(123, 456, 123, 455, 0, 1);
    expect_subtraction(123, 456, 123, 456, 0, 0);
    expect_subtraction(123, 456, 123, 457, -1, 999_999_999);

    expect_subtraction(124, 456, 123, 455, 1, 1);
    expect_subtraction(124, 456, 123, 456, 1, 0);
    expect_subtraction(124, 456, 123, 457, 0, 999_999_999);

    expect_subtraction(-0x7fff_ffff_ffff_ffff, 999_999_995, 1, 999_999_994, i64::MIN, 1);
    expect_subtraction(-0x7fff_ffff_ffff_ffff, 999_999_995, 1, 999_999_995, i64::MIN, 0);
    expect_subtraction(-0x7fff_ffff_ffff_ffff, 999_999_995, 1, 999_999_996, i64::MIN, 0);
}

#[test]
fn arithmetic_saturates_at_both_ends() {
    assert_eq!(Duration::max() + Duration::from_nanoseconds(1), Duration::max());
    assert_eq!(Duration::max() + Duration::max(), Duration::max());
    assert_eq!(Duration::min() - Duration::from_nanoseconds(1), Duration::min());
    assert_eq!(Duration::min() + Duration::min(), Duration::min());
    assert_eq!(Duration::max() - Duration::min(), Duration::max());
    assert_eq!(Duration::min() - Duration::max(), Duration::min());
    assert_eq!(Duration::zero() - Duration::min(), Duration::max());
    assert_eq!(Duration::zero() - Duration::max(), duration(i64::MIN, 1));

    let mut accumulated = Duration::max();
    accumulated += Duration::from_seconds(1);
    assert_eq!(accumulated, Duration::max());
    accumulated = Duration::min();
    accumulated -= Duration::from_seconds(1);
    assert_eq!(accumulated, Duration::min());
}

#[test]
fn rounding() {
    assert_eq!(duration(2, 800_800_800).to_seconds(), 2);
    assert_eq!(duration(2, 800_800_800).to_milliseconds(), 2_800);
    assert_eq!(duration(2, 800_800_800).to_microseconds(), 2_800_800);
    assert_eq!(duration(2, 800_800_800).to_nanoseconds(), 2_800_800_800);
    assert_eq!(duration(-2, 800_800_800).to_seconds(), -1);
    assert_eq!(duration(-2, 800_800_800).to_milliseconds(), -1_199);
    assert_eq!(duration(-2, 800_800_800).to_microseconds(), -1_199_199);
    assert_eq!(duration(-2, 800_800_800).to_nanoseconds(), -1_199_199_200);

    assert_eq!(duration(0, 0).to_seconds(), 0);
    assert_eq!(duration(0, 0).to_milliseconds(), 0);
    assert_eq!(duration(0, 0).to_microseconds(), 0);
    assert_eq!(duration(0, 0).to_nanoseconds(), 0);

    assert_eq!(duration(0, 1).to_seconds(), 0);
    assert_eq!(duration(0, 1).to_milliseconds(), 0);
    assert_eq!(duration(0, 1).to_microseconds(), 0);
    assert_eq!(duration(0, 1).to_nanoseconds(), 1);
    assert_eq!(duration(0, -1).to_seconds(), 0);
    assert_eq!(duration(0, -1).to_milliseconds(), 0);
    assert_eq!(duration(0, -1).to_microseconds(), 0);
    assert_eq!(duration(0, -1).to_nanoseconds(), -1);

    assert_eq!(duration(-9223372037, 145_224_191).to_nanoseconds(), i64::MIN);
    assert_eq!(duration(-9223372037, 145_224_192).to_nanoseconds(), i64::MIN);
    assert_eq!(
        duration(-9223372037, 145_224_193).to_nanoseconds(),
        -0x7fff_ffff_ffff_ffff
    );
    assert_eq!(
        duration(9223372036, 854_775_806).to_nanoseconds(),
        0x7fff_ffff_ffff_fffe
    );
    assert_eq!(duration(9223372036, 854_775_807).to_nanoseconds(), i64::MAX);
    assert_eq!(duration(9223372036, 854_775_808).to_nanoseconds(), i64::MAX);
}

#[test]
fn truncation() {
    assert_eq!(duration(2, 0).to_seconds(), 2);
    assert_eq!(duration(-2, 0).to_seconds(), -2);
    assert_eq!(duration(2, 800_800_800).to_seconds(), 2);
    assert_eq!(duration(2, 800_800_800).to_milliseconds(), 2_800);
    assert_eq!(duration(2, 800_800_800).to_microseconds(), 2_800_800);
    assert_eq!(duration(-2, -800_800_800).to_seconds(), -2);
    assert_eq!(duration(-2, -800_800_800).to_milliseconds(), -2_800);
    assert_eq!(duration(-2, -800_800_800).to_microseconds(), -2_800_800);

    assert_eq!(Duration::min().to_seconds(), i64::MIN);
    assert_eq!(Duration::max().to_seconds(), i64::MAX);

    assert_eq!(duration(-9223372036854776, 191_000_000).to_milliseconds(), i64::MIN);
    assert_eq!(duration(-9223372036854776, 192_000_000).to_milliseconds(), i64::MIN);
    assert_eq!(
        duration(-9223372036854776, 192_000_001).to_milliseconds(),
        -0x7fff_ffff_ffff_ffff
    );
    assert_eq!(
        duration(-9223372036854776, 193_000_000).to_milliseconds(),
        -0x7fff_ffff_ffff_ffff
    );
    assert_eq!(
        duration(9223372036854775, 806_000_000).to_milliseconds(),
        0x7fff_ffff_ffff_fffe
    );
    assert_eq!(
        duration(9223372036854775, 806_999_999).to_milliseconds(),
        0x7fff_ffff_ffff_fffe
    );
    assert_eq!(duration(9223372036854775, 807_000_000).to_milliseconds(), i64::MAX);
    assert_eq!(duration(9223372036854775, 808_000_000).to_milliseconds(), i64::MAX);

    assert_eq!(duration(-9223372036855, 224_191_000).to_microseconds(), i64::MIN);
    assert_eq!(duration(-9223372036855, 224_192_000).to_microseconds(), i64::MIN);
    assert_eq!(
        duration(-9223372036855, 224_192_001).to_microseconds(),
        -0x7fff_ffff_ffff_ffff
    );
    assert_eq!(
        duration(-9223372036855, 224_193_000).to_microseconds(),
        -0x7fff_ffff_ffff_ffff
    );
    assert_eq!(
        duration(9223372036854, 775_806_000).to_microseconds(),
        0x7fff_ffff_ffff_fffe
    );
    assert_eq!(
        duration(9223372036854, 775_806_999).to_microseconds(),
        0x7fff_ffff_ffff_fffe
    );
    assert_eq!(duration(9223372036854, 775_807_000).to_microseconds(), i64::MAX);
    assert_eq!(duration(9223372036854, 775_808_000).to_microseconds(), i64::MAX);
}

#[test]
fn flooring() {
    assert_eq!(duration(2, 800_800_800).to_floored_seconds(), 2);
    assert_eq!(duration(2, 800_800_800).to_floored_milliseconds(), 2_800);
    assert_eq!(duration(-2, -800_800_800).to_floored_seconds(), -3);
    assert_eq!(duration(-2, -800_800_800).to_floored_milliseconds(), -2_801);
    assert_eq!(duration(0, -1).to_floored_seconds(), -1);
    assert_eq!(duration(0, -1).to_floored_milliseconds(), -1);

    assert_eq!(Duration::min().to_floored_seconds(), i64::MIN);
    assert_eq!(Duration::max().to_floored_seconds(), i64::MAX);
    assert_eq!(Duration::min().to_floored_milliseconds(), i64::MIN);
    assert_eq!(Duration::max().to_floored_milliseconds(), i64::MAX);
    assert_eq!(
        Duration::from_milliseconds(i64::MIN + 1).to_floored_milliseconds(),
        i64::MIN + 1
    );

    let after_epoch = UnixDateTime::from_nanoseconds_since_epoch(2_800_800_800);
    assert_eq!(after_epoch.seconds_since_epoch(), 2);
    assert_eq!(after_epoch.milliseconds_since_epoch(), 2_800);
    let before_epoch = UnixDateTime::from_nanoseconds_since_epoch(-2_800_800_800);
    assert_eq!(before_epoch.seconds_since_epoch(), -3);
    assert_eq!(before_epoch.milliseconds_since_epoch(), -2_801);
}

#[test]
fn ceiling() {
    assert_eq!(duration(2, 800_800_800).to_ceiled_milliseconds(), 2_801);
    assert_eq!(duration(2, 800_000_000).to_ceiled_milliseconds(), 2_800);
    assert_eq!(duration(-2, -800_800_800).to_ceiled_milliseconds(), -2_800);
    assert_eq!(duration(0, 1).to_ceiled_milliseconds(), 1);
    assert_eq!(duration(0, -1).to_ceiled_milliseconds(), 0);

    assert_eq!(Duration::min().to_ceiled_milliseconds(), i64::MIN);
    assert_eq!(Duration::max().to_ceiled_milliseconds(), i64::MAX);
    assert_eq!(
        Duration::from_milliseconds(i64::MIN + 1).to_ceiled_milliseconds(),
        i64::MIN + 1
    );
}

#[test]
fn is_negative() {
    let small = Duration::from_nanoseconds(10);
    let large = Duration::from_nanoseconds(15);
    let mut result = small - large;
    assert_eq!(result.to_nanoseconds(), -5);
    assert!(result.is_negative());

    result = large - small;
    assert_eq!(result.to_nanoseconds(), 5);
    assert!(!result.is_negative());

    assert!(!Duration::zero().is_negative());
    assert!(Duration::zero().is_zero());
    assert!(!Duration::from_nanoseconds(-1).is_zero());
}

#[test]
fn comparisons() {
    assert_eq!(Duration::from_nanoseconds(123), duration(0, 123));
    assert!(Duration::from_milliseconds(100) > Duration::from_milliseconds(10));
    assert_eq!(Duration::from_nanoseconds(1000), Duration::from_microseconds(1));
    assert!(Duration::from_seconds(1) > Duration::from_milliseconds(1));
    assert!(Duration::from_milliseconds(100) >= Duration::from_microseconds(100_000));
    assert!(Duration::from_milliseconds(100) >= Duration::from_microseconds(99_999));
    assert!(Duration::from_milliseconds(100) <= Duration::from_microseconds(100_000));
    assert!(Duration::from_milliseconds(100) <= Duration::from_microseconds(100_001));
    assert_ne!(Duration::from_seconds(1), Duration::from_seconds(2));
    assert!(Duration::min() < duration(i64::MIN, 1));
    assert!(Duration::from_seconds(i64::MAX) < Duration::max());
    assert_eq!(Duration::default(), Duration::zero());
}

#[test]
fn years_to_days_since_epoch_points() {
    let test_data: [(i64, i64); 29] = [
        (1969, -365),
        (1970, 0),
        (1971, 365),
        (1900, -25567),
        (2023, 19358),
        (1800, -62091),
        (2100, 47482),
        (0, -719528),
        (-1, -719893),
        (-2, -720258),
        (-3, -720623),
        (-4, -720989),
        (-5, -721354),
        (-6, -721719),
        (4000, 741442),
        (-10000, -4371953),
        (10000, 2932897),
        (-1000000, -365962028),
        (1000000, 364522972),
        (-5877640, -2147483456),
        (5881474, 2147444740),
        // Very important year: https://github.com/SerenityOS/serenity/pull/16760#issuecomment-1369054745
        (-999999, -365961662),
        // The following two values haven't been verified by any other algorithm, but are very close to "year * 365.2425", and prove that there is no UB due to signed overflow:
        (2147483647, 784351576412),
        (-2147483648, -784353015833),
        // Years beyond the range of an int:
        (2147483648, 784351576777),
        (-2147483649, -784353016198),
        (4294967295, 1568703872717),
        (1000000000000, 365242499280472),
        (-1000000000000, -365242500719528),
    ];
    for (year, expected_days) in test_data {
        let actual_days = years_to_days_since_epoch(year);
        assert_eq!(actual_days, expected_days);
    }
}

#[test]
fn days_since_epoch() {
    assert_eq!(super::days_since_epoch(1970, 1, 1), 0);
    assert_eq!(super::days_since_epoch(1970, 1, 2), 1);
    assert_eq!(super::days_since_epoch(1970, 2, 1), 31);
    assert_eq!(super::days_since_epoch(1970, 2, 27), 57);
    assert_eq!(super::days_since_epoch(1970, 2, 28), 58);
    assert_eq!(super::days_since_epoch(1970, 2, 29), 59); // doesn't really exist
    assert_eq!(super::days_since_epoch(1970, 3, 1), 59);
    assert_eq!(super::days_since_epoch(1971, 1, 1), 365);
    assert_eq!(super::days_since_epoch(1972, 1, 1), 730);
    assert_eq!(super::days_since_epoch(1972, 2, 1), 761);
    assert_eq!(super::days_since_epoch(1972, 2, 27), 787);
    assert_eq!(super::days_since_epoch(1972, 2, 28), 788);
    assert_eq!(super::days_since_epoch(1972, 2, 29), 789);
    assert_eq!(super::days_since_epoch(1972, 3, 1), 790);

    // At least shouldn't crash:
    assert_eq!(super::days_since_epoch(1971, 1, 0), 364);
    assert_eq!(super::days_since_epoch(1971, 0, 1), 365);
    assert_eq!(super::days_since_epoch(1971, 0, 0), 365);
    assert_eq!(super::days_since_epoch(1971, 13, 3), 365);

    // I can't easily verify that these values are perfectly exact and correct, but they're close enough.
    // Also, for these "years" the most important thing is to avoid crashing (i.e. signed overflow UB).
    // Observe that these are very close to the naive guess of 365.2425 days per year.
    assert_eq!(super::days_since_epoch(0, 1, 1), -719528);
    assert_eq!(super::days_since_epoch(-1_000_000, 1, 1), -365962028);
    assert_eq!(super::days_since_epoch(-2_147_483_648, 1, 1), -784353015833); // Guess: 784353015832
    assert_eq!(super::days_since_epoch(1_000_000, 1, 1), 364522972);
    assert_eq!(super::days_since_epoch(2_147_483_647, 1, 1), 784351576412); // Guess: 784351576411
    assert_eq!(super::days_since_epoch(2_147_483_647, 12, 31), 784351576776); // Guess: 784351576777
    assert_eq!(super::days_since_epoch(2_147_483_647, 12, 255), 784351577000);
    assert_eq!(super::days_since_epoch(4_294_967_295, 12, 31), 1568703873081);
    // FIXME: shouldn't crash: EXPECT_EQ(days_since_epoch(2'147'483'647, 255, 255), 784351577000);
    // FIXME: Restrict interface to only take sensible types, and ensure callers pass only sensible values for that type.
}

#[test]
fn div_floor_by() {
    assert_eq!(floor_div_by::<4>(-5), -2);
    assert_eq!(floor_div_by::<4>(-4), -1);
    assert_eq!(floor_div_by::<4>(-3), -1);
    assert_eq!(floor_div_by::<4>(-2), -1);
    assert_eq!(floor_div_by::<4>(-1), -1);
    assert_eq!(floor_div_by::<4>(0), 0);
    assert_eq!(floor_div_by::<4>(1), 0);
    assert_eq!(floor_div_by::<4>(2), 0);
    assert_eq!(floor_div_by::<4>(3), 0);
    assert_eq!(floor_div_by::<4>(4), 1);
    assert_eq!(floor_div_by::<4>(5), 1);
    assert_eq!(floor_div_by::<4>(6), 1);
    assert_eq!(floor_div_by::<4>(7), 1);
    assert_eq!(floor_div_by::<4>(8), 2);
}

#[test]
fn mod_zeros_in_range() {
    assert_eq!(super::mod_zeros_in_range::<4>(0, 0), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 1), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 2), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 3), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 4), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 5), 2);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 6), 2);

    assert_eq!(super::mod_zeros_in_range::<4>(1, 1), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 2), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 3), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 4), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 5), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 6), 1);

    assert_eq!(super::mod_zeros_in_range::<4>(2, 2), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(2, 3), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(2, 4), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(2, 5), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(2, 6), 1);

    assert_eq!(super::mod_zeros_in_range::<4>(3, 3), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(3, 4), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(3, 5), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(3, 6), 1);

    assert_eq!(super::mod_zeros_in_range::<4>(4, 4), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(4, 5), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(4, 6), 1);

    assert_eq!(super::mod_zeros_in_range::<4>(5, 5), 0);
    assert_eq!(super::mod_zeros_in_range::<4>(5, 6), 0);

    assert_eq!(super::mod_zeros_in_range::<4>(6, 6), 0);

    assert_eq!(super::mod_zeros_in_range::<4>(-5, 3), 2);
    assert_eq!(super::mod_zeros_in_range::<4>(-4, 3), 2);
    assert_eq!(super::mod_zeros_in_range::<4>(-3, 3), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(-2, 3), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(-1, 3), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(0, 3), 1);
    assert_eq!(super::mod_zeros_in_range::<4>(1, 3), 0);
}

#[test]
fn years_to_days_since_epoch_span() {
    let test_data_start_year = 1900;
    // Data was pre-computed with a slow, but known-correct implementation.
    let test_data: [i64; 606] = [
        -25567, -25202, -24837, -24472, -24107, -23741, -23376, -23011, -22646, -22280, -21915, -21550, -21185, -20819,
        -20454, -20089, -19724, -19358, -18993, -18628, -18263, -17897, -17532, -17167, -16802, -16436, -16071, -15706,
        -15341, -14975, -14610, -14245, -13880, -13514, -13149, -12784, -12419, -12053, -11688, -11323, -10958, -10592,
        -10227, -9862, -9497, -9131, -8766, -8401, -8036, -7670, -7305, -6940, -6575, -6209, -5844, -5479, -5114,
        -4748, -4383, -4018, -3653, -3287, -2922, -2557, -2192, -1826, -1461, -1096, -731, -365, 0, 365, 730, 1096,
        1461, 1826, 2191, 2557, 2922, 3287, 3652, 4018, 4383, 4748, 5113, 5479, 5844, 6209, 6574, 6940, 7305, 7670,
        8035, 8401, 8766, 9131, 9496, 9862, 10227, 10592, 10957, 11323, 11688, 12053, 12418, 12784, 13149, 13514,
        13879, 14245, 14610, 14975, 15340, 15706, 16071, 16436, 16801, 17167, 17532, 17897, 18262, 18628, 18993, 19358,
        19723, 20089, 20454, 20819, 21184, 21550, 21915, 22280, 22645, 23011, 23376, 23741, 24106, 24472, 24837, 25202,
        25567, 25933, 26298, 26663, 27028, 27394, 27759, 28124, 28489, 28855, 29220, 29585, 29950, 30316, 30681, 31046,
        31411, 31777, 32142, 32507, 32872, 33238, 33603, 33968, 34333, 34699, 35064, 35429, 35794, 36160, 36525, 36890,
        37255, 37621, 37986, 38351, 38716, 39082, 39447, 39812, 40177, 40543, 40908, 41273, 41638, 42004, 42369, 42734,
        43099, 43465, 43830, 44195, 44560, 44926, 45291, 45656, 46021, 46387, 46752, 47117, 47482, 47847, 48212, 48577,
        48942, 49308, 49673, 50038, 50403, 50769, 51134, 51499, 51864, 52230, 52595, 52960, 53325, 53691, 54056, 54421,
        54786, 55152, 55517, 55882, 56247, 56613, 56978, 57343, 57708, 58074, 58439, 58804, 59169, 59535, 59900, 60265,
        60630, 60996, 61361, 61726, 62091, 62457, 62822, 63187, 63552, 63918, 64283, 64648, 65013, 65379, 65744, 66109,
        66474, 66840, 67205, 67570, 67935, 68301, 68666, 69031, 69396, 69762, 70127, 70492, 70857, 71223, 71588, 71953,
        72318, 72684, 73049, 73414, 73779, 74145, 74510, 74875, 75240, 75606, 75971, 76336, 76701, 77067, 77432, 77797,
        78162, 78528, 78893, 79258, 79623, 79989, 80354, 80719, 81084, 81450, 81815, 82180, 82545, 82911, 83276, 83641,
        84006, 84371, 84736, 85101, 85466, 85832, 86197, 86562, 86927, 87293, 87658, 88023, 88388, 88754, 89119, 89484,
        89849, 90215, 90580, 90945, 91310, 91676, 92041, 92406, 92771, 93137, 93502, 93867, 94232, 94598, 94963, 95328,
        95693, 96059, 96424, 96789, 97154, 97520, 97885, 98250, 98615, 98981, 99346, 99711, 100076, 100442, 100807,
        101172, 101537, 101903, 102268, 102633, 102998, 103364, 103729, 104094, 104459, 104825, 105190, 105555, 105920,
        106286, 106651, 107016, 107381, 107747, 108112, 108477, 108842, 109208, 109573, 109938, 110303, 110669, 111034,
        111399, 111764, 112130, 112495, 112860, 113225, 113591, 113956, 114321, 114686, 115052, 115417, 115782, 116147,
        116513, 116878, 117243, 117608, 117974, 118339, 118704, 119069, 119435, 119800, 120165, 120530, 120895, 121260,
        121625, 121990, 122356, 122721, 123086, 123451, 123817, 124182, 124547, 124912, 125278, 125643, 126008, 126373,
        126739, 127104, 127469, 127834, 128200, 128565, 128930, 129295, 129661, 130026, 130391, 130756, 131122, 131487,
        131852, 132217, 132583, 132948, 133313, 133678, 134044, 134409, 134774, 135139, 135505, 135870, 136235, 136600,
        136966, 137331, 137696, 138061, 138427, 138792, 139157, 139522, 139888, 140253, 140618, 140983, 141349, 141714,
        142079, 142444, 142810, 143175, 143540, 143905, 144271, 144636, 145001, 145366, 145732, 146097, 146462, 146827,
        147193, 147558, 147923, 148288, 148654, 149019, 149384, 149749, 150115, 150480, 150845, 151210, 151576, 151941,
        152306, 152671, 153037, 153402, 153767, 154132, 154498, 154863, 155228, 155593, 155959, 156324, 156689, 157054,
        157420, 157785, 158150, 158515, 158881, 159246, 159611, 159976, 160342, 160707, 161072, 161437, 161803, 162168,
        162533, 162898, 163264, 163629, 163994, 164359, 164725, 165090, 165455, 165820, 166186, 166551, 166916, 167281,
        167647, 168012, 168377, 168742, 169108, 169473, 169838, 170203, 170569, 170934, 171299, 171664, 172030, 172395,
        172760, 173125, 173491, 173856, 174221, 174586, 174952, 175317, 175682, 176047, 176413, 176778, 177143, 177508,
        177874, 178239, 178604, 178969, 179335, 179700, 180065, 180430, 180796, 181161, 181526, 181891, 182257, 182622,
        182987, 183352, 183718, 184083, 184448, 184813, 185179, 185544, 185909, 186274, 186640, 187005, 187370, 187735,
        188101, 188466, 188831, 189196, 189562, 189927, 190292, 190657, 191023, 191388, 191753, 192118, 192484, 192849,
        193214, 193579, 193944, 194309, 194674, 195039, 195405,
    ];
    for (offset, &expected_days) in test_data.iter().enumerate() {
        let year = offset as i64 + test_data_start_year;
        let actual_days = years_to_days_since_epoch(year);
        assert_eq!(actual_days, expected_days);
    }
}

#[test]
fn day_of_week() {
    assert_eq!(super::day_of_week(1970, 1, 1), 4);
    assert_eq!(super::day_of_week(1970, 1, -6), 4);
    assert_eq!(super::day_of_week(1970, 1, 32), 0);
    assert_eq!(super::day_of_week(2000, 1, 1), 6);
    assert_eq!(super::day_of_week(2000, 2, 29), 2);
    assert_eq!(super::day_of_week(2026, 12, 10), 4);
    assert_eq!(super::day_of_week(1, 1, 1), 1);
    assert_eq!(super::day_of_week(0, 1, 1), 6);
    assert_eq!(super::day_of_week(0, 3, 1), 3);
    assert_eq!(super::day_of_week(-1, 12, 31), 5);
    assert_eq!(super::day_of_week(-400, 1, 1), 6);
    assert_eq!(super::day_of_week(-2_147_483_648, 1, 1), 2);
    assert_eq!(super::day_of_week(2_147_483_647, 12, 31), 2);
    assert_eq!(super::day_of_week(4_294_967_295, 12, 31), 6);
    assert_eq!(super::day_of_week(-4_294_967_296, 1, 1), 5);
}

#[test]
fn iso8061_weeks_in_year() {
    assert_eq!(super::iso8061_weeks_in_year(2004), 53);
    assert_eq!(super::iso8061_weeks_in_year(2021), 52);
    assert_eq!(super::iso8061_weeks_in_year(2026), 53);
    assert_eq!(super::iso8061_weeks_in_year(0), 52);
    assert_eq!(super::iso8061_weeks_in_year(-2), 53);
    assert_eq!(super::iso8061_weeks_in_year(-30), 53);
    assert_eq!(super::iso8061_weeks_in_year(4_294_967_204), 53);
    assert_eq!(super::iso8061_weeks_in_year(4_294_967_295), 52);
    assert_eq!(super::iso8061_weeks_in_year(-2_147_483_692), 53);
}

#[test]
fn from_unix_time_parts_common_values() {
    // Non-negative "common" values.
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        0,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 0, 1).offset_to_epoch(),
        0,
        1_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 0, 999).offset_to_epoch(),
        0,
        999_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 1, 2).offset_to_epoch(),
        1,
        2_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 59, 0).offset_to_epoch(),
        59,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 1, 0, 0).offset_to_epoch(),
        60,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 59, 0, 0).offset_to_epoch(),
        3540,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 1, 0, 0, 0).offset_to_epoch(),
        3600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 23, 0, 0, 0).offset_to_epoch(),
        82800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 2, 0, 0, 0, 0).offset_to_epoch(),
        86400,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 2, 1, 0, 0, 0, 0).offset_to_epoch(),
        2678400,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 2, 27, 0, 0, 0, 0).offset_to_epoch(),
        4924800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 2, 28, 0, 0, 0, 0).offset_to_epoch(),
        5011200,
        0,
    );
    // Note that this day does *not* exist:
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 2, 29, 0, 0, 0, 0).offset_to_epoch(),
        5097600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 3, 0, 0, 0, 0, 0).offset_to_epoch(),
        5011200,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 3, 1, 0, 0, 0, 0).offset_to_epoch(),
        5097600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 3, 2, 0, 0, 0, 0).offset_to_epoch(),
        5184000,
        0,
    );

    expect_duration(
        UnixDateTime::from_unix_time_parts(1971, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        31536000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        63072000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 2, 1, 0, 0, 0, 0).offset_to_epoch(),
        65750400,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 2, 27, 0, 0, 0, 0).offset_to_epoch(),
        67996800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 2, 28, 0, 0, 0, 0).offset_to_epoch(),
        68083200,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 2, 29, 0, 0, 0, 0).offset_to_epoch(),
        68169600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1972, 3, 1, 0, 0, 0, 0).offset_to_epoch(),
        68256000,
        0,
    );

    expect_duration(
        UnixDateTime::from_unix_time_parts(2023, 5, 24, 18, 44, 40, 0).offset_to_epoch(),
        1684953880,
        0,
    );
}

#[test]
fn from_unix_time_parts_negative() {
    // Negative "common" values. These aren't really that well-defined, but we must make sure we don't crash.
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 0, 23, 0, 0, 0).offset_to_epoch(),
        -3600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 0, 24, 0, 0, 0).offset_to_epoch(),
        0,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 0, 31, 0, 0, 0, 0).offset_to_epoch(),
        0,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 11, 30, 0, 0, 0, 0).offset_to_epoch(),
        28771200,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 12, 1, 0, 0, 0, 0).offset_to_epoch(),
        28857600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 12, 31, 0, 0, 0, 0).offset_to_epoch(),
        31449600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1971, 0, 0, 0, 0, 0, 0).offset_to_epoch(),
        31536000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1971, 0, 1, 0, 0, 0, 0).offset_to_epoch(),
        31536000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1971, 1, 0, 0, 0, 0, 0).offset_to_epoch(),
        31449600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1971, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        31536000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1969, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -31536000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 3, 1, 0, 0, 0, 0).offset_to_epoch(),
        -57974400,
        0,
    );
    // Leap day!
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 2, 29, 0, 0, 0, 0).offset_to_epoch(),
        -58060800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 2, 28, 0, 0, 0, 0).offset_to_epoch(),
        -58147200,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 2, 27, 0, 0, 0, 0).offset_to_epoch(),
        -58233600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 2, 1, 0, 0, 0, 0).offset_to_epoch(),
        -60480000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1968, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -63158400,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1967, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -94694400,
        0,
    );
}

#[test]
fn from_milliseconds() {
    expect_duration(Duration::from_milliseconds(0), 0, 0);
    expect_duration(Duration::from_milliseconds(42), 0, 42_000_000);
    expect_duration(Duration::from_milliseconds(-1), -1, 999_000_000);
    expect_duration(Duration::from_milliseconds(-1_000_000_000), -1_000_000, 0);
    expect_duration(Duration::from_milliseconds(1_000_000_000), 1_000_000, 0);
    expect_duration(Duration::from_milliseconds(i64::MAX), 9223372036854775, 807_000_000);
    expect_duration(Duration::from_milliseconds(i64::MIN), -9223372036854776, 192_000_000);
}

#[test]
fn from_unix_time_parts_overflow() {
    // Negative overflow
    // I can't easily verify that these values are perfectly exact and correct, but they're close enough.
    // Also, for these "years" the most important thing is to avoid crashing (i.e. signed overflow UB).
    expect_duration(
        UnixDateTime::from_unix_time_parts(0, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -62167219200,
        0,
    ); // Guess: -62167195440, off by 23760 seconds
    expect_duration(
        UnixDateTime::from_unix_time_parts(-1_000_000, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -31619119219200,
        0,
    ); // Guess: -31619119195440, off by the same 23760 seconds
    expect_duration(
        UnixDateTime::from_unix_time_parts(-2_147_483_648, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -67768100567971200,
        0,
    ); // Guess: -67768100567916336, off by 54864 seconds
    expect_duration(
        UnixDateTime::from_unix_time_parts(-2_147_483_648, 1, 0, 0, 0, 0, 0).offset_to_epoch(),
        -67768100568057600,
        0,
    ); // Guess: -67768100568002736, off by the same 54864 seconds
    expect_duration(
        UnixDateTime::from_unix_time_parts(-2_147_483_648, 0, 0, 0, 0, 0, 0).offset_to_epoch(),
        -67768100567971200,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(-2_147_483_649, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        -67768100599507200,
        0,
    );

    // Positive overflow
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 0, 65535).offset_to_epoch(),
        65,
        535_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 0, 255, 0).offset_to_epoch(),
        255,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 0, 255, 0, 0).offset_to_epoch(),
        15300,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 1, 255, 0, 0, 0).offset_to_epoch(),
        918000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 1, 255, 0, 0, 0, 0).offset_to_epoch(),
        21945600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 12, 1, 0, 0, 0, 0).offset_to_epoch(),
        28857600,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1970, 255, 1, 0, 0, 0, 0).offset_to_epoch(),
        0,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(1_000_000, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        31494784780800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(2_147_483_647, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        67767976201996800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(2_147_483_647, 12, 255, 0, 0, 0, 0).offset_to_epoch(),
        67767976252800000,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(2_147_483_647, 12, 255, 255, 255, 255, 65535).offset_to_epoch(),
        67767976253733620,
        535_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(2_147_483_647, 255, 255, 255, 255, 255, 65535).offset_to_epoch(),
        67767976202930420,
        535_000_000,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(2_147_483_648, 1, 1, 0, 0, 0, 0).offset_to_epoch(),
        67767976233532800,
        0,
    );
    expect_duration(
        UnixDateTime::from_unix_time_parts(4_294_967_295, 12, 31, 23, 59, 59, 999).offset_to_epoch(),
        135536014634284799,
        999_000_000,
    );
}

#[test]
fn dates_to_times() {
    let seconds = |year, month, day, hour, minute, second| {
        UnixDateTime::from_unix_time_parts(year, month, day, hour, minute, second, 0).seconds_since_epoch()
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
fn civil_from_days_inverts_days_since_epoch() {
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(-1), (1969, 12, 31));
    assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    assert_eq!(civil_from_days(-719_528), (0, 1, 1));
    for days in (-1_000_000..1_000_000).step_by(7) {
        let (year, month, day) = civil_from_days(days);
        assert_eq!(super::days_since_epoch(year, u32::from(month), i64::from(day)), days);
    }
}

#[test]
fn year_u32_max() {
    let year = i64::from(u32::MAX);
    assert_eq!(years_to_days_since_epoch(year), 1_568_703_872_717);
    assert_eq!(super::days_since_epoch(year, 12, 31), 1_568_703_873_081);
    assert_eq!(civil_from_days(1_568_703_873_081), (year, 12, 31));
    assert_eq!(days_in_month(year, 2), 28);
    assert_eq!(super::day_of_week(year, 12, 31), 6);
    assert_eq!(super::iso8061_weeks_in_year(year), 52);
    expect_duration(
        UnixDateTime::from_unix_time_parts(year, 12, 31, 23, 59, 59, 999).offset_to_epoch(),
        135_536_014_634_284_799,
        999_000_000,
    );
}

#[test]
fn from_microseconds_and_nanoseconds() {
    expect_duration(Duration::from_microseconds(-1), -1, 999_999_000);
    expect_duration(Duration::from_microseconds(i64::MIN), -9223372036855, 224_192_000);
    expect_duration(Duration::from_nanoseconds(-1), -1, 999_999_999);
    expect_duration(Duration::from_nanoseconds(i64::MIN), -9223372037, 145_224_192);
    expect_duration(Duration::from_nanoseconds(i64::MAX), 9223372036, 854_775_807);
}

#[test]
fn maybe_from_seconds_and_nanoseconds() {
    assert_eq!(
        Duration::maybe_from_seconds_and_nanoseconds(i64::MAX, 999_999_999),
        Some(Duration::max())
    );
    assert_eq!(
        Duration::maybe_from_seconds_and_nanoseconds(i64::MIN, 0),
        Some(Duration::min())
    );
    assert_eq!(
        Duration::maybe_from_seconds_and_nanoseconds(-2, 500_000_000),
        Some(Duration::from_milliseconds(-1_500))
    );
    assert_eq!(Duration::maybe_from_seconds_and_nanoseconds(0, 1_000_000_000), None);
    assert_eq!(Duration::maybe_from_seconds_and_nanoseconds(0, u32::MAX), None);
}

#[test]
fn from_f64_seconds() {
    let max_seconds = Duration::from_seconds(i64::MAX);
    assert_eq!(Duration::from_seconds_f64(f64::from(f32::MAX)), max_seconds);
    let smaller_float = f32::from_bits(f32::MAX.to_bits() - 1);
    assert_eq!(Duration::from_seconds_f64(f64::from(smaller_float)), max_seconds);
    let max_representable_float = f32::from_bits((i64::MAX as f32).to_bits() - 1);
    let max_representable_float_as_integer = 9223371487098961920;
    assert_eq!(
        Duration::from_seconds_f64(f64::from(max_representable_float)),
        Duration::from_seconds(max_representable_float_as_integer)
    );

    let min_seconds = Duration::from_seconds(i64::MIN);
    assert_eq!(Duration::from_seconds_f64(f64::from(f32::MIN)), min_seconds);
    assert_eq!(Duration::from_seconds_f64(f64::from(-smaller_float)), min_seconds);
    assert_eq!(
        Duration::from_seconds_f64(f64::from(-max_representable_float)),
        Duration::from_seconds(-max_representable_float_as_integer)
    );

    assert_eq!(Duration::from_seconds_f64(1.5), Duration::from_milliseconds(1500));
    assert_eq!(
        Duration::from_seconds_f64(f64::from(205321.25f32)),
        Duration::from_milliseconds(205321250)
    );
    assert_eq!(Duration::from_seconds_f64(-0.25), Duration::from_milliseconds(-250));
    assert_eq!(Duration::from_seconds_f64(-1.75), Duration::from_milliseconds(-1750));

    assert_eq!(
        Duration::from_seconds_f64(6.548117914),
        Duration::from_nanoseconds(6_548_117_914)
    );
    assert_eq!(Duration::from_seconds_f64(6.548117914).to_seconds_f64(), 6.548117914);
    assert_eq!(
        Duration::from_seconds_f64(-6.548117914),
        Duration::from_nanoseconds(-6_548_117_914)
    );
    assert_eq!(Duration::from_seconds_f64(0.9999999996), Duration::from_seconds(1));
}

#[test]
fn from_f64_seconds_edge_cases() {
    assert_eq!(
        Duration::from_seconds_f64(f64::INFINITY),
        Duration::from_seconds(i64::MAX)
    );
    assert_eq!(
        Duration::from_seconds_f64(f64::NEG_INFINITY),
        Duration::from_seconds(i64::MIN)
    );
    assert_eq!(Duration::from_seconds_f64(-0.0), Duration::zero());
    assert_eq!(Duration::from_seconds_f64(-1e-20), Duration::zero());
    assert_eq!(Duration::from_seconds_f64(-0.9999999996), Duration::from_seconds(-1));
    assert_eq!(Duration::from_seconds_f64(0.5e-9), Duration::from_nanoseconds(1));
    assert_eq!(Duration::from_seconds_f64(0.4e-9), Duration::zero());
    assert_eq!(Duration::from_seconds_f64(-0.4e-9), Duration::zero());
    assert_eq!(Duration::from_seconds_f64(-0.6e-9), Duration::from_nanoseconds(-1));
    assert_eq!(
        Duration::from_seconds_f64(i64::MIN as f64),
        Duration::from_seconds(i64::MIN)
    );

    assert_eq!(Duration::max().to_seconds_f64(), i64::MAX as f64 + 0.999999999);
    assert_eq!(Duration::min().to_seconds_f64(), i64::MIN as f64);
    assert_eq!(Duration::from_milliseconds(-1500).to_seconds_f64(), -1.5);
}

#[test]
#[should_panic(expected = "Converting float NaN seconds")]
fn from_f64_seconds_refuses_nan() {
    let _ = Duration::from_seconds_f64(f64::NAN);
}

#[test]
fn time_units() {
    assert_eq!(Duration::from_time_units(1, 1, 1), Duration::from_seconds(1));
    assert_eq!(
        Duration::from_time_units(-312, 1, 48_000),
        Duration::from_microseconds(-6_500)
    );
    assert_eq!(
        Duration::from_time_units(960, 1, 48_000),
        Duration::from_microseconds(20_000)
    );
    assert_eq!(Duration::from_time_units(8, 4, 1), Duration::from_seconds(32));
    assert_eq!(
        Duration::from_time_units(3, 3, 2_000_000_000),
        Duration::from_nanoseconds(5)
    );
    assert_eq!(
        Duration::from_time_units(4, 3, 2_000_000_000),
        Duration::from_nanoseconds(6)
    );
    assert_eq!(
        Duration::from_time_units(999_999_998, 1, 2_000_000_000),
        Duration::from_nanoseconds(499_999_999)
    );
    assert_eq!(
        Duration::from_time_units(999_999_999, 1, 2_000_000_000),
        Duration::from_nanoseconds(500_000_000)
    );
    assert_eq!(
        Duration::from_time_units(1_000_000_000, 1, 2_000_000_000),
        Duration::from_nanoseconds(500_000_000)
    );

    assert_eq!(
        Duration::from_time_units(i64::MAX, 1, 2),
        Duration::from_seconds(i64::MAX / 2) + Duration::from_milliseconds(500)
    );
    assert_eq!(
        Duration::from_time_units(i64::MAX / 2, 2, 1),
        Duration::from_seconds(i64::MAX - 1)
    );
    assert_eq!(Duration::from_time_units((i64::MAX / 2) + 1, 2, 1), Duration::max());
    assert_eq!(
        Duration::from_time_units(i64::MIN / 2, 2, 1),
        Duration::from_seconds(i64::MIN)
    );
    assert_eq!(Duration::from_time_units((i64::MIN / 2) - 1, 2, 1), Duration::min());

    assert_eq!(Duration::from_time_units(-43776, 1, 14592), Duration::from_seconds(-3));

    assert_eq!(
        Duration::from_time_units(i64::MIN, 1, 2),
        Duration::from_seconds(i64::MIN / 2)
    );
    assert_eq!(
        Duration::from_time_units(i64::MIN + 1, 1, 2),
        Duration::from_seconds(i64::MIN / 2) + Duration::from_milliseconds(500)
    );
    assert_eq!(
        Duration::from_time_units(i64::MIN, 1, 3),
        Duration::from_seconds(i64::MIN / 3) - Duration::from_nanoseconds(666_666_667)
    );

    assert_eq!(Duration::from_time_units(-1, 1, 2_000_000_000), Duration::zero());
    assert_eq!(
        Duration::from_time_units(-2, 1, 2_000_000_000),
        Duration::from_nanoseconds(-1)
    );

    assert_eq!(Duration::from_milliseconds(999).to_time_units(1, 48_000), 47_952);
    assert_eq!(Duration::from_milliseconds(-12_500).to_time_units(1, 1_000), -12_500);

    assert_eq!(Duration::from_nanoseconds(154_489_696).to_time_units(1, 48_000), 7_416);
    assert_eq!(Duration::from_nanoseconds(154_489_375).to_time_units(1, 48_000), 7_415);
    assert_eq!(
        Duration::from_nanoseconds(-154_489_696).to_time_units(1, 48_000),
        -7_416
    );
    assert_eq!(
        Duration::from_nanoseconds(-154_489_375).to_time_units(1, 48_000),
        -7_415
    );
    assert_eq!(Duration::from_nanoseconds(1_900_000_000).to_time_units(3, 2), 1);
    assert_eq!(Duration::from_nanoseconds(1_800_000_000).to_time_units(3, 1), 1);
    assert_eq!(Duration::from_seconds(3).to_time_units(4, 1), 1);
    assert_eq!(Duration::from_seconds(4).to_time_units(4, 1), 1);
    assert_eq!(Duration::from_seconds(5).to_time_units(4, 1), 1);
    assert_eq!(Duration::from_seconds(6).to_time_units(4, 1), 2);

    assert_eq!(
        Duration::from_seconds(2_147_483_649).to_time_units(1, u32::MAX),
        i64::MAX
    );
    assert_eq!(
        Duration::from_seconds(2_147_483_648).to_time_units(1, u32::MAX),
        i64::MAX - i64::from(u32::MAX / 2)
    );

    assert_eq!(
        (Duration::from_seconds(1) + Duration::from_nanoseconds(999_999_999)).to_time_units(u32::MAX, u32::MAX - 1),
        2
    );
}

#[test]
fn time_units_round_negative_values_to_the_nearest_unit() {
    assert_eq!(Duration::from_seconds(-2).to_time_units(3, 1), -1);
    assert_eq!(Duration::from_seconds(-1).to_time_units(3, 1), 0);
    assert_eq!(Duration::from_seconds(-3).to_time_units(4, 1), -1);
    assert_eq!(Duration::from_seconds(-5).to_time_units(4, 1), -1);
    assert_eq!(Duration::from_nanoseconds(-1_900_000_000).to_time_units(3, 2), -1);
    assert_eq!(Duration::from_nanoseconds(-1_800_000_000).to_time_units(3, 1), -1);
    assert_eq!(Duration::from_nanoseconds(-1).to_time_units(1, 1), 0);
    assert_eq!(Duration::from_nanoseconds(-500_000_001).to_time_units(1, 1), -1);

    // Ties go towards +inf whatever the sign.
    assert_eq!(Duration::from_seconds(6).to_time_units(4, 1), 2);
    assert_eq!(Duration::from_seconds(-6).to_time_units(4, 1), -1);
    assert_eq!(Duration::from_milliseconds(500).to_time_units(1, 1), 1);
    assert_eq!(Duration::from_milliseconds(-500).to_time_units(1, 1), 0);
    assert_eq!(Duration::from_milliseconds(-1500).to_time_units(1, 1), -1);
}

#[test]
fn time_units_saturate_at_both_ends() {
    assert_eq!(Duration::max().to_time_units(1, 2), i64::MAX);
    assert_eq!(Duration::min().to_time_units(1, 2), i64::MIN);
    assert_eq!(
        Duration::from_seconds(-2_147_483_649).to_time_units(1, u32::MAX),
        i64::MIN
    );
    assert_eq!(
        Duration::max().to_time_units(u32::MAX, 1),
        i64::MAX / i64::from(u32::MAX) + 1
    );
    assert_eq!(
        Duration::min().to_time_units(u32::MAX, 1),
        i64::MIN / i64::from(u32::MAX) - 1
    );

    assert_eq!(Duration::from_time_units(i64::MAX, 2, 1), Duration::max());
    assert_eq!(Duration::from_time_units(i64::MIN, 2, 1), Duration::min());
    assert_eq!(
        Duration::from_time_units(i64::MAX, u32::MAX, u32::MAX),
        Duration::from_seconds(i64::MAX)
    );
    assert_eq!(
        Duration::from_time_units(i64::MIN, u32::MAX, u32::MAX),
        Duration::from_seconds(i64::MIN)
    );
    assert_eq!(
        Duration::from_time_units(1 << 62, 4, 8),
        Duration::from_seconds(1 << 61)
    );
    assert_eq!(
        Duration::from_time_units(i64::MAX, 1, 1),
        Duration::from_seconds(i64::MAX)
    );
    assert_eq!(Duration::from_time_units(i64::MIN, 1, 1), Duration::min());
}

#[test]
#[should_panic(expected = "From time units with zero numerator")]
fn from_time_units_refuses_a_zero_numerator() {
    let _ = Duration::from_time_units(1, 0, 1);
}

#[test]
#[should_panic(expected = "From time units with zero denominator")]
fn from_time_units_refuses_a_zero_denominator() {
    let _ = Duration::from_time_units(1, 1, 0);
}

#[test]
#[should_panic(expected = "To time units with zero numerator")]
fn to_time_units_refuses_a_zero_numerator() {
    let _ = Duration::from_seconds(1).to_time_units(0, 1);
}

#[test]
fn scaled_by() {
    assert_eq!(Duration::zero().scaled_by(5, 7), Duration::zero());
    assert_eq!(Duration::from_seconds(7).scaled_by(0, 1), Duration::zero());
    assert_eq!(Duration::from_seconds(7).scaled_by(1, 1), Duration::from_seconds(7));
    assert_eq!(
        Duration::from_milliseconds(2_500).scaled_by(5, 5),
        Duration::from_milliseconds(2_500)
    );

    assert_eq!(Duration::from_seconds(2).scaled_by(1, 2), Duration::from_seconds(1));
    assert_eq!(Duration::from_seconds(1).scaled_by(2, 1), Duration::from_seconds(2));
    assert_eq!(
        Duration::from_milliseconds(500).scaled_by(2, 1),
        Duration::from_seconds(1)
    );
    assert_eq!(
        Duration::from_seconds(1).scaled_by(1, 2),
        Duration::from_milliseconds(500)
    );

    assert_eq!(
        Duration::from_milliseconds(2_500).scaled_by(1, 3),
        Duration::from_nanoseconds(833_333_333)
    );
    assert_eq!(
        Duration::from_milliseconds(2_500).scaled_by(2, 3),
        Duration::from_nanoseconds(1_666_666_667)
    );
    assert_eq!(
        Duration::from_seconds(3).scaled_by(7, 2),
        Duration::from_milliseconds(10_500)
    );
    assert_eq!(
        Duration::from_milliseconds(1).scaled_by(48_000, 1_000),
        Duration::from_milliseconds(48)
    );

    assert_eq!(
        Duration::from_milliseconds(-1_500).scaled_by(2, 3),
        Duration::from_seconds(-1)
    );
    assert_eq!(Duration::from_seconds(-3).scaled_by(2, 3), Duration::from_seconds(-2));
    assert_eq!(
        Duration::from_milliseconds(-500).scaled_by(3, 2),
        Duration::from_milliseconds(-750)
    );
    assert_eq!(
        Duration::from_nanoseconds(-1).scaled_by(1, 1),
        Duration::from_nanoseconds(-1)
    );

    assert_eq!(
        Duration::from_nanoseconds(1).scaled_by(1, 2),
        Duration::from_nanoseconds(1)
    );
    assert_eq!(
        Duration::from_nanoseconds(1).scaled_by(1, 3),
        Duration::from_nanoseconds(0)
    );
    assert_eq!(
        Duration::from_nanoseconds(2).scaled_by(1, 3),
        Duration::from_nanoseconds(1)
    );
    assert_eq!(
        Duration::from_nanoseconds(3).scaled_by(2, 3),
        Duration::from_nanoseconds(2)
    );
    assert_eq!(
        Duration::from_nanoseconds(-1).scaled_by(1, 2),
        Duration::from_nanoseconds(0)
    );

    assert_eq!(
        Duration::from_nanoseconds(999_999_999).scaled_by(1, 1),
        Duration::from_nanoseconds(999_999_999)
    );
    assert_eq!(
        (Duration::from_seconds(0) + Duration::from_nanoseconds(999_999_999)).scaled_by(2, 1),
        Duration::from_seconds(1) + Duration::from_nanoseconds(999_999_998)
    );

    assert_eq!(Duration::from_seconds(i64::MAX).scaled_by(2, 1), Duration::max());
    assert_eq!(Duration::from_seconds(i64::MIN).scaled_by(2, 1), Duration::min());
    assert_eq!(
        Duration::from_seconds(1 << 62).scaled_by(4, 8),
        Duration::from_seconds(1 << 61)
    );
    assert_eq!(
        Duration::from_seconds(-(1 << 62)).scaled_by(4, 8),
        Duration::from_seconds(-(1 << 61))
    );
}

#[test]
fn scaled_by_saturates_at_both_ends() {
    assert_eq!(Duration::max().scaled_by(3, 2), Duration::max());
    assert_eq!(Duration::min().scaled_by(3, 2), Duration::min());
    assert_eq!(Duration::max().scaled_by(1, 1), Duration::max());
    assert_eq!(Duration::max().scaled_by(1, 2), duration(i64::MAX / 2, 1_000_000_000));
    assert_eq!(duration(i64::MAX / 3, 999_999_999).scaled_by(3, 1), Duration::max());
    assert_eq!(
        duration(i64::MAX / 2, 999_999_999).scaled_by(2, 1),
        duration(i64::MAX, 999_999_998)
    );
}

#[test]
#[should_panic(expected = "Scaled by with zero denominator")]
fn scaled_by_refuses_a_zero_denominator() {
    let _ = Duration::from_seconds(1).scaled_by(1, 0);
}

#[test]
fn format_duration() {
    assert_eq!(format!("{}", Duration::from_seconds(0)), "0");
    assert_eq!(format!("{}", Duration::from_seconds(i64::MAX)), "9223372036854775807");
    assert_eq!(format!("{}", Duration::from_seconds(i64::MIN)), "-9223372036854775808");

    assert_eq!(format!("{}", Duration::from_microseconds(6_500)), "0.0065");
    assert_eq!(format!("{}", Duration::from_microseconds(-6_500)), "-0.0065");
    assert_eq!(format!("{}", Duration::from_milliseconds(-1_500)), "-1.5");

    assert_eq!(format!("{}", Duration::from_nanoseconds(1)), "0.000000001");
    assert_eq!(format!("{}", Duration::from_nanoseconds(999_999_999)), "0.999999999");
    assert_eq!(format!("{}", Duration::from_nanoseconds(-999_999_999)), "-0.999999999");

    assert_eq!(format!("{:05}", Duration::from_seconds(1)), "00001");
    assert_eq!(format!("{:8}", Duration::from_milliseconds(1_250)), "    1.25");
    assert_eq!(format!("{:|>4}", Duration::from_seconds(1)), "|||1");
    assert_eq!(
        format!("{:.<20}", Duration::from_nanoseconds(1_050_250_000_001)),
        "1050.250000001......"
    );
    assert_eq!(format!("{:^5}", Duration::from_milliseconds(1_500)), " 1.5 ");
    assert_eq!(format!("{:^+6}", Duration::from_milliseconds(1_500)), " +1.5 ");

    assert_eq!(
        format!("{:.10}", Duration::from_milliseconds(100_000_500)),
        "100000.5000000000"
    );
    assert_eq!(format!("{:.0}", Duration::from_milliseconds(67_500)), "67");
    assert_eq!(format!("{:.0}", Duration::from_nanoseconds(123_456_789)), "0");
    assert_eq!(format!("{:.3}", Duration::from_nanoseconds(123_456_789)), "0.123");
    assert_eq!(format!("{:.9}", Duration::from_milliseconds(500)), "0.500000000");
    assert_eq!(
        format!("{:.21}", Duration::from_milliseconds(500)),
        "0.500000000000000000000"
    );

    assert_eq!(format!("{:#}", Duration::from_milliseconds(12_054)), "12.054s");
    assert_eq!(format!("{:^#8}", Duration::from_milliseconds(1_512)), " 1.512s ");
}

#[test]
fn format_duration_limits() {
    assert_eq!(format!("{}", Duration::max()), "9223372036854775807.999999999");
    assert_eq!(format!("{}", Duration::min()), "-9223372036854775808");
    assert_eq!(format!("{}", duration(i64::MIN, 1)), "-9223372036854775807.999999999");
    assert_eq!(format!("{:+}", Duration::zero()), "+0");
    assert_eq!(format!("{:8}", Duration::from_milliseconds(-1_250)), "   -1.25");
}

#[test]
fn monotonic_time() {
    let time = MonotonicTime::from_nanoseconds(-2_800_800_800);
    assert_eq!(time.seconds(), -3);
    assert_eq!(time.milliseconds(), -2_801);
    assert_eq!(time.nanoseconds(), -2_800_800_800);
    assert_eq!(time.nanoseconds_within_second(), 199_199_200);
    assert_eq!(time.to_seconds_f64(), -3.0 + 0.1991992);

    assert_eq!(MonotonicTime::default().nanoseconds(), 0);
    assert_eq!(
        time + Duration::from_nanoseconds(800_800_800),
        MonotonicTime::from_nanoseconds(-2_000_000_000)
    );
    assert_eq!(
        time - Duration::from_seconds(1),
        MonotonicTime::from_nanoseconds(-3_800_800_800)
    );
    assert_eq!(
        MonotonicTime::from_nanoseconds(5) - MonotonicTime::from_nanoseconds(7),
        Duration::from_nanoseconds(-2)
    );
    let mut advanced = time;
    advanced += Duration::from_seconds(3);
    assert_eq!(advanced, MonotonicTime::from_nanoseconds(199_199_200));
    assert!(time < advanced);

    let far_future = MonotonicTime::default() + Duration::max();
    assert_eq!(far_future + Duration::from_seconds(1), far_future);
    assert_eq!(far_future.nanoseconds(), i64::MAX);
    assert_eq!(
        far_future - (MonotonicTime::default() + Duration::min()),
        Duration::max()
    );
}

#[cfg(unix)]
#[test]
fn monotonic_time_reads_clock_monotonic() {
    let read_clock_monotonic = || {
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: now is a local that the call writes to.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
        now.tv_sec * 1_000_000_000 + now.tv_nsec
    };
    let before = read_clock_monotonic();
    let now = MonotonicTime::now().nanoseconds();
    let after = read_clock_monotonic();
    assert!(before <= now && now <= after);
}

#[test]
fn coarse_monotonic_time_follows_monotonic_time_within_a_tick() {
    let before = MonotonicTime::now();
    let first = MonotonicTime::now_coarse();
    let second = MonotonicTime::now_coarse();
    let after = MonotonicTime::now();
    assert!(first <= second);
    assert!(second <= after);
    assert!(before - first <= Duration::from_milliseconds(100));
}

#[test]
fn unix_date_time() {
    assert_eq!(UnixDateTime::default(), UnixDateTime::epoch());
    assert_eq!(UnixDateTime::earliest().offset_to_epoch(), Duration::min());
    assert_eq!(UnixDateTime::latest().offset_to_epoch(), Duration::max());
    assert_eq!(
        UnixDateTime::from_seconds_since_epoch(-2).offset_to_epoch(),
        Duration::from_seconds(-2)
    );
    assert_eq!(
        UnixDateTime::from_milliseconds_since_epoch(-1).milliseconds_since_epoch(),
        -1
    );
    assert_eq!(
        UnixDateTime::from_milliseconds_since_epoch(-1).seconds_since_epoch(),
        -1
    );
    assert_eq!(UnixDateTime::latest().nanoseconds_since_epoch(), i64::MAX);
    assert_eq!(UnixDateTime::earliest().nanoseconds_since_epoch(), i64::MIN);
    assert_eq!(UnixDateTime::from_milliseconds_since_epoch(1500).to_seconds_f64(), 1.5);

    let time = UnixDateTime::from_seconds_since_epoch(10);
    assert_eq!(
        time + Duration::from_milliseconds(5),
        UnixDateTime::from_milliseconds_since_epoch(10_005)
    );
    assert_eq!(
        time - Duration::from_seconds(12),
        UnixDateTime::from_seconds_since_epoch(-2)
    );
    assert_eq!(
        time - UnixDateTime::from_milliseconds_since_epoch(12_000),
        Duration::from_seconds(-2)
    );
    let mut moved = time;
    moved += Duration::from_seconds(5);
    moved -= Duration::from_seconds(1);
    assert_eq!(moved, UnixDateTime::from_seconds_since_epoch(14));

    assert_eq!(
        UnixDateTime::latest() + Duration::from_seconds(1),
        UnixDateTime::latest()
    );
    assert_eq!(
        UnixDateTime::earliest() - Duration::from_seconds(1),
        UnixDateTime::earliest()
    );
    assert_eq!(UnixDateTime::latest() - UnixDateTime::earliest(), Duration::max());
    assert!(UnixDateTime::earliest() < UnixDateTime::from_seconds_since_epoch(i64::MIN + 1));
}

#[test]
fn unix_date_time_now_reads_the_system_clock() {
    let since_epoch = |time: std::time::SystemTime| {
        time.duration_since(std::time::UNIX_EPOCH)
            .map(|offset| i64::try_from(offset.as_nanos()).unwrap())
            .unwrap()
    };
    let before = since_epoch(std::time::SystemTime::now());
    let now = UnixDateTime::now().nanoseconds_since_epoch();
    let after = since_epoch(std::time::SystemTime::now());
    assert!(before <= now && now <= after);
}

#[test]
fn std_duration() {
    assert_eq!(
        Duration::from_nanoseconds(1_500_000_001).to_std_duration(),
        std::time::Duration::new(1, 500_000_001)
    );
    assert_eq!(Duration::zero().to_std_duration(), std::time::Duration::ZERO);
    assert_eq!(
        Duration::from_nanoseconds(-1).to_std_duration(),
        std::time::Duration::ZERO
    );
    assert_eq!(Duration::min().to_std_duration(), std::time::Duration::ZERO);
    assert_eq!(
        Duration::max().to_std_duration(),
        std::time::Duration::from_nanos(i64::MAX as u64)
    );
}
