/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Digit scanning and decimal conversion for JSON.parse.

/// The decimal prefix of the next eight bytes, as a value and a digit count.
#[inline(always)]
pub(crate) fn digit_chunk(units: &[u8]) -> Option<(u64, usize)> {
    let chunk = units.first_chunk()?;
    let word = u64::from_le_bytes(*chunk);
    // The first non-digit sets its high bit when subtracting '0' or adding 0x7f - '9'.
    // Earlier digits cannot carry or borrow across the byte boundary.
    let lane_digits = word.wrapping_sub(0x3030_3030_3030_3030);
    let invalid = (lane_digits | word.wrapping_add(0x4646_4646_4646_4646)) & 0x8080_8080_8080_8080;
    let count = (invalid.trailing_zeros() / 8) as usize;
    if count == 0 {
        return Some((0, 0));
    }
    let lane_digits = lane_digits << ((8 - count) * 8);
    // Form pairs of digits in the even bytes, then accumulate the four pairs in
    // the high half of the sum with the weights 10^6, 10^4, 10^2 and 1.
    let pairs = lane_digits.wrapping_mul(10).wrapping_add(lane_digits >> 8);
    let even = pairs & 0x0000_00ff_0000_00ff;
    let odd = (pairs >> 16) & 0x0000_00ff_0000_00ff;
    let high = even.wrapping_mul((1_000_000 << 32) + 100);
    let low = odd.wrapping_mul((10_000 << 32) + 1);
    Some((high.wrapping_add(low) >> 32, count))
}

/// Convert the significand times a small power of ten with just one rounding.
#[inline(always)]
pub(crate) fn scale_significand(digits: u64, exponent: i32) -> Option<f64> {
    // Powers of ten through 10^22 are exactly representable in a double.
    const POWERS_OF_TEN: [f64; 23] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
        1e20, 1e21, 1e22,
    ];

    if exponent == 0 {
        return Some(digits as f64);
    }
    let magnitude = exponent.unsigned_abs() as usize;
    let power = *POWERS_OF_TEN.get(magnitude)?;
    if digits <= 1 << 53 {
        // Both operands are exact.
        return Some(if exponent < 0 {
            digits as f64 / power
        } else {
            digits as f64 * power
        });
    }

    // Rounding the digits before scaling can change the last bit. Keep both
    // operands as integers when the power of ten fits in u64.
    if magnitude > 19 {
        return None;
    }
    let power = power as u64;
    Some(if exponent < 0 {
        rounded_quotient(digits, power)
    } else {
        (u128::from(digits) * u128::from(power)) as f64
    })
}

/// Convert a ratio of two positive integers to the nearest double, with ties to even.
#[inline(always)]
fn rounded_quotient(numerator: u64, denominator: u64) -> f64 {
    // Scale the quotient into [2^62, 2^64), retaining at least ten bits beyond
    // the 53 bits of precision of a double. The dividend fits in 127 bits.
    let shift = 63 + numerator.leading_zeros() - denominator.leading_zeros();
    let dividend = u128::from(numerator) << shift;
    let divisor = u128::from(denominator);
    let quotient = (dividend / divisor) as u64;
    let has_remainder = !dividend.is_multiple_of(divisor);
    // Rounding boundaries are even integers at this scale. Remember a nonzero
    // remainder in the low bit so that only a true tie rounds to even.
    let rounded = (quotient | u64::from(has_remainder)) as f64;
    rounded * f64::from_bits(u64::from(1023 - shift) << 52)
}

#[cfg(test)]
mod tests {
    use super::{digit_chunk, scale_significand};

    #[test]
    fn digit_chunks_stop_at_the_first_non_digit() {
        for lane in 0..8 {
            for byte in u8::MIN..=u8::MAX {
                let mut bytes = *b"98765432";
                bytes[lane] = byte;
                let digits = bytes.iter().take_while(|byte| byte.is_ascii_digit());
                let length = digits.clone().count();
                let value = digits.fold(0u64, |value, byte| value * 10 + u64::from(byte - b'0'));
                assert_eq!(digit_chunk(&bytes), Some((value, length)));
            }
        }
        assert_eq!(digit_chunk(b"1234567"), None);
    }

    #[test]
    fn large_significands_round_like_the_decimal_parser() {
        for exponent in 1..=19 {
            for bits in 53..=63 {
                for numerator in (1u64 << bits) - 16..=(1u64 << bits) + 16 {
                    let expected = format!("{numerator}e-{exponent}").parse::<f64>().unwrap();
                    assert_eq!(scale_significand(numerator, -exponent), Some(expected));
                }
            }
        }
    }
}
