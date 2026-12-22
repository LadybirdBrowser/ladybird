/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The digit generation of Number.prototype: the parts of toExponential, toFixed, toPrecision and toString(radix)
//! that run once the arguments are validated and x is known to be finite, as functions returning ASCII strings.

use ak::Utf16String;
use num_bigint::BigUint;
use num_integer::Integer;
use num_traits::{FromPrimitive, One, ToPrimitive};

use crate::runtime::string_conversions::{BinaryDecomposition, convert_to_decimal_exponential_form, decompose_double};

pub(super) const DIGITS: [u8; 36] = *b"0123456789abcdefghijklmnopqrstuvwxyz";

/// 2^64, the smallest double too large for a u64.
const U64_LIMIT: f64 = 18_446_744_073_709_551_616.0;

const fn count_digits(number: u64) -> u8 {
    match number.checked_ilog10() {
        Some(exponent) => exponent as u8 + 1,
        None => 1,
    }
}

/// Crypto::UnsignedBigInteger::count_digits_in_base(10).
fn count_decimal_digits(value: &BigUint) -> usize {
    value.to_str_radix(10).len()
}

fn power_of_ten(exponent: i32) -> BigUint {
    BigUint::from(10u32).pow(exponent.unsigned_abs())
}

/// A nonnegative integer, in a u64 where the arithmetic that made it fits one, which is the common case.
enum Digits {
    Small(u64),
    Big(BigUint),
}

impl Digits {
    fn count(&self) -> usize {
        match self {
            Digits::Small(value) => usize::from(count_digits(*value)),
            Digits::Big(value) => count_decimal_digits(value),
        }
    }

    fn is_power_of_ten(&self, exponent: i32) -> bool {
        match self {
            Digits::Small(value) => u32::try_from(exponent)
                .ok()
                .and_then(|exponent| 10u64.checked_pow(exponent))
                .is_some_and(|power| power == *value),
            Digits::Big(value) => *value == power_of_ten(exponent),
        }
    }

    fn to_big(&self) -> BigUint {
        match self {
            Digits::Small(value) => BigUint::from(*value),
            Digits::Big(value) => value.clone(),
        }
    }

    /// Appends the digits of the decimal representation (in order, with no leading zeroes).
    fn write_to(&self, string: &mut NumberString) {
        match self {
            Digits::Small(value) => string.push_bytes(write_digits(*value, 10, &mut [0; 20])),
            Digits::Big(value) => string.push_bytes(value.to_str_radix(10).as_bytes()),
        }
    }
}

struct SignificandAndExponent {
    significand: Digits,
    exponent: i32,
}

fn compute_significand_and_exponent_with_precision(number: f64, precision: i32) -> SignificandAndExponent {
    let result = ak::convert_to_decimal_exponential_form(number, ak::RemoveTrailingZeroes::No);
    let mut exponent = result.exponent + i32::from(count_digits(result.fraction)) - 1;

    // Decompose the number into its exact binary representation. An IEEE-754 double is exactly equal to:
    //
    //     binary_significand * 2 ^ binary_exponent
    let decomposition = decompose_double(number);
    let binary_significand = decomposition.significand;
    let binary_exponent = decomposition.exponent;

    // Compute the significand from the binary representation using exact arithmetic. We are effectively after:
    //
    //    significand = round(number * 10 ^ (precision - exponent - 1))
    //
    // Using the binary representation of the number, that becomes:
    //
    //    significand = round(binary_significand * (2 ^ binary_exponent) * (10 ^ (precision - exponent - 1)))
    //
    // Below, we arrange this as a fraction, placing any negative values into the denominator to ensure that the math
    // involves only unsigned integers.
    let compute_significand = |exponent: i32| {
        // 10 ^ (precision - exponent - 1)
        let scale = precision - exponent - 1;

        // OPTIMIZATION: For a nonnegative scale, this is round(number * 10 ^ scale), the n of toFixed with scale
        //               fraction digits, which fits a u64 for the small precisions that are common.
        if let Ok(fraction_digits) = u32::try_from(scale)
            && let Some(significand) = try_compute_to_fixed_scaled_integer_in_u64(number, fraction_digits)
        {
            return Digits::Small(significand);
        }

        let mut numerator = BigUint::from(binary_significand);
        let mut denominator = BigUint::one();

        // 2 ^ binary_exponent
        if binary_exponent > 0 {
            numerator <<= binary_exponent.unsigned_abs();
        } else if binary_exponent < 0 {
            denominator <<= binary_exponent.unsigned_abs();
        }

        if scale > 0 {
            numerator *= power_of_ten(scale);
        } else if scale < 0 {
            denominator *= power_of_ten(scale);
        }

        let (mut quotient, remainder) = numerator.div_rem(&denominator);

        // Round half-up to distinguish between equally valid candidates.
        if (remainder << 1u32) >= denominator {
            quotient += 1u32;
        }

        Digits::Big(quotient)
    };

    // The exponent computed from Ryu can be off-by-one at boundaries (e.g. when rounding 9.9999... up to 10.0). If the
    // resulting digit count is incorrect, we adjust the exponent and recompute the significand.
    let mut significand = compute_significand(exponent);

    let precision_digit_count = precision.unsigned_abs() as usize;
    let digit_count = significand.count();
    if digit_count > precision_digit_count {
        exponent += 1;
        significand = compute_significand(exponent);
    } else if digit_count < precision_digit_count {
        exponent -= 1;
        significand = compute_significand(exponent);
    }

    // When the computed significand is exactly (10 ^ (precision - 1)), then we have two candidate representations of
    // the original number:
    //
    //    candidate_a = significand * (10 ^ (exponent - precision + 1))
    //    candidate_b = alternate * (10 ^ (exponent - precision))
    //
    // Where alternate = compute_significand(exponent - 1).
    //
    // We want to know which candidate is closest to the original number (x). Tie breaks go to the larger value
    // (candidate_a), so we only pick candidate_b if:
    //
    //    candidate_a - x > x - candidate_b
    //    candidate_a + candidate_b > 2 * x
    //
    // Substituting the candidates and simplifying the left-hand side of this comparison, we have:
    //
    //    lhs = significand * (10 ^ (exponent - precision + 1)) + alternate * (10 ^ (exponent - precision))
    //    lhs = (significand * 10 + alternate) * (10 ^ (exponent - precision))
    //
    // And substituting the binary decomposition for the right-hand side of this comparison, we have:
    //
    //    rhs = 2 * binary_significand * (2 ^ binary_exponent)
    //
    // Similar to `compute_significand` above, we take care to clear any negative exponents to ensure that the math
    // involves only unsigned integers.
    if significand.is_power_of_ten(precision - 1) {
        let alternate = compute_significand(exponent - 1);

        if alternate.count() == precision_digit_count {
            let mut lhs = significand.to_big() * 10u32 + alternate.to_big();
            let mut rhs = BigUint::from(binary_significand) * 2u32;

            // 10 ^ (exponent - precision)
            let scale = exponent - precision;
            if scale > 0 {
                lhs *= power_of_ten(scale);
            } else if scale < 0 {
                rhs *= power_of_ten(scale);
            }

            // 2 ^ binary_exponent
            if binary_exponent > 0 {
                rhs <<= binary_exponent.unsigned_abs();
            } else if binary_exponent < 0 {
                lhs <<= binary_exponent.unsigned_abs();
            }

            if lhs > rhs {
                significand = alternate;
                exponent -= 1;
            }
        }
    }

    SignificandAndExponent { significand, exponent }
}

fn compute_to_fixed_scaled_integer(number: f64, fraction_digits: u32) -> BigUint {
    let decomposition = decompose_double(number);
    let binary_significand = BigUint::from(decomposition.significand);
    let binary_exponent = decomposition.exponent;

    let numerator = binary_significand * BigUint::from(5u32).pow(fraction_digits);
    let binary_scale = binary_exponent + fraction_digits as i32;
    if binary_scale >= 0 {
        return numerator << binary_scale.unsigned_abs();
    }

    let denominator = BigUint::one() << binary_scale.unsigned_abs();
    let (mut quotient, remainder) = numerator.div_rem(&denominator);

    // Pick the larger integer if x * 10^f is exactly between two candidates.
    if (remainder << 1u32) >= denominator {
        quotient += 1u32;
    }

    quotient
}

// OPTIMIZATION: For f ≤ 27, 5^f fits in a u64, so binary_significand * 5^f fits in 116 bits, and n can be computed exactly
//               with 128-bit arithmetic instead of arbitrary-precision integers. Returns None when n doesn't
//               fit in a u64, or when the double is large enough to need a left shift; the caller falls back to
//               compute_to_fixed_scaled_integer() in those cases.
fn try_compute_to_fixed_scaled_integer_in_u64(number: f64, fraction_digits: u32) -> Option<u64> {
    const POWERS_OF_FIVE: [u64; 28] = {
        let mut powers = [0u64; 28];
        powers[0] = 1;
        let mut i = 1;
        while i < powers.len() {
            powers[i] = powers[i - 1] * 5;
            i += 1;
        }
        powers
    };

    let power_of_five = *POWERS_OF_FIVE.get(fraction_digits as usize)?;

    let BinaryDecomposition {
        significand: binary_significand,
        exponent: binary_exponent,
    } = decompose_double(number);

    let binary_scale = binary_exponent + fraction_digits as i32;
    if binary_scale >= 0 {
        return None;
    }

    // n = round(numerator / 2^shift), picking the larger integer on a tie. Since numerator < 2^116, n is 0 whenever
    // shift ≥ 117. Otherwise, adding one at the bit below the cut and then dropping it rounds ties upward.
    let shift = binary_scale.unsigned_abs();
    if shift >= 117 {
        return Some(0);
    }

    let numerator = u128::from(binary_significand) * u128::from(power_of_five);
    let n = ((numerator >> (shift - 1)) + 1) >> 1;
    u64::try_from(n).ok()
}

fn exponent_sign_and_digits(exponent: i32) -> (u8, u32) {
    if exponent < 0 {
        (b'-', exponent.unsigned_abs())
    } else {
        (b'+', exponent.unsigned_abs())
    }
}

/// 21.1.3.2 Number.prototype.toExponential ( fractionDigits ), https://tc39.es/ecma262/#sec-number.prototype.toexponential
/// Steps 6-15, for a finite x. fraction_digits is f, or None when fractionDigits is undefined; f is at most 100.
pub fn to_exponential(number: f64, fraction_digits: Option<u32>) -> NumberString {
    debug_assert!(number.is_finite());
    debug_assert!(fraction_digits.is_none_or(|digits| digits <= 100));

    let mut fraction_digit_count = fraction_digits.unwrap_or(0);

    // 6. Set x to ℝ(x).
    let mut number = number;

    // 7. Let s be the empty String.
    let mut sign: &[u8] = b"";

    let mut number_string = NumberString::default();
    let exponent;

    // 8. If x < 0, then
    if number < 0.0 {
        // a. Set s to "-".
        sign = b"-";

        // b. Set x to -x.
        number = -number;
    }

    // 9. If x = 0, then
    if number == 0.0 {
        // a. Let m be the String value consisting of f + 1 occurrences of the code unit 0x0030 (DIGIT ZERO).
        number_string.push_zeros(fraction_digit_count as usize + 1);

        // b. Let e be 0.
        exponent = 0;
    }
    // 10. Else,
    else {
        let significand;

        // a. If fractionDigits is not undefined, then
        if fraction_digits.is_some() {
            // i. Let e and n be integers such that 10^f ≤ n < 10^(f+1) and for which n × 10^(e-f) - x is as close to
            //    zero as possible. If there are two such sets of e and n, pick the e and n for which n × 10^(e-f) is
            //    larger.
            let result = compute_significand_and_exponent_with_precision(number, fraction_digit_count as i32 + 1);

            significand = result.significand;
            exponent = result.exponent;
        }
        // b. Else,
        else {
            // i. Let e, n, and f be integers such that f ≥ 0, 10^f ≤ n < 10^(f+1), 𝔽(n × 10^(e-f)) is 𝔽(x), and f is
            //    as small as possible. Note that the decimal representation of n has f + 1 digits, n is not divisible
            //    by 10, and the least significant digit of n is not necessarily uniquely determined by these criteria.
            let result = convert_to_decimal_exponential_form(number);

            significand = Digits::Small(result.fraction);
            fraction_digit_count = u32::from(count_digits(result.fraction)) - 1;
            exponent = result.exponent + fraction_digit_count as i32;
        }

        // c. Let m be the String value consisting of the digits of the decimal representation of n (in order, with no leading zeroes).
        significand.write_to(&mut number_string);
    }

    let mut result = NumberString::default();
    result.push_bytes(sign);

    // 11. If f ≠ 0, then
    if fraction_digit_count != 0 {
        // a. Let a be the first code unit of m.
        // b. Let b be the other f code units of m.
        // c. Set m to the string-concatenation of a, ".", and b.
        result.push_bytes(&number_string.as_bytes()[..1]);
        result.push_bytes(b".");
        result.push_bytes(&number_string.as_bytes()[1..]);
    } else {
        result.push_bytes(number_string.as_bytes());
    }

    // 12. If e = 0, then
    //     a. Let c be "+".
    //     b. Let d be "0".
    // 13. Else,
    //     a. If e > 0, let c be "+".
    //     b. Else,
    //         i. Assert: e < 0.
    //         ii. Let c be "-".
    //         iii. Set e to -e.
    //     c. Let d be the String value consisting of the digits of the decimal representation of e (in order, with no leading zeroes).
    let (exponent_sign, exponent_digits) = exponent_sign_and_digits(exponent);

    // 14. Set m to the string-concatenation of m, "e", c, and d.
    // 15. Return the string-concatenation of s and m.
    result.push_exponent(exponent_sign, exponent_digits);
    result
}

/// 21.1.3.3 Number.prototype.toFixed ( fractionDigits ), https://tc39.es/ecma262/#sec-number.prototype.tofixed
/// Steps 7-12, for a finite x and an f of at most 100. Returns None for step 10, where x ≥ 10^21 and the result is
/// ToString of the original x.
pub fn to_fixed(number: f64, fraction_digits: u32) -> Option<NumberString> {
    debug_assert!(number.is_finite());
    debug_assert!(fraction_digits <= 100);

    // 7. Set x to ℝ(x).
    let mut number = number;

    // 8. Let s be the empty String.
    // 9. If x < 0, then
    //    a. Set s to "-".
    let s = if number < 0.0 { "-" } else { "" };
    //    b. Set x to -x.
    if number < 0.0 {
        number = -number;
    }

    // 10. If x ≥ 10^21, then
    //     a. Let m be ! ToString(𝔽(x)).
    if number >= 1e+21 {
        return None;
    }

    // 11. Else,
    //     a. Let n be an integer for which n / (10^f) - x is as close to zero as possible. If there are two such n, pick the larger n.
    //     b. If n = 0, let m be the String "0". Otherwise, let m be the String value consisting of the digits of the decimal representation of n (in order, with no leading zeroes).
    //     c. If f ≠ 0, then
    //         i. Let k be the length of m.
    //         ii. If k ≤ f, then
    //             1. Let z be the String value consisting of f + 1 - k occurrences of the code unit 0x0030 (DIGIT ZERO).
    //             2. Set m to the string-concatenation of z and m.
    //             3. Set k to f + 1.
    //         iii. Let a be the first k - f code units of m.
    //         iv. Let b be the other f code units of m.
    //         v. Set m to the string-concatenation of a, ".", and b.
    // 12. Return the string-concatenation of s and m.

    let fraction_digit_count = fraction_digits as usize;

    let mut u64_digit_buffer = [0; 20];
    let big_integer_digits;
    let digits: &[u8] = match try_compute_to_fixed_scaled_integer_in_u64(number, fraction_digits) {
        Some(n) => write_digits(n, 10, &mut u64_digit_buffer),
        None => {
            big_integer_digits = compute_to_fixed_scaled_integer(number, fraction_digits).to_str_radix(10);
            big_integer_digits.as_bytes()
        }
    };

    // NB: Build the result in a single pass: the sign, then m zero-padded to at least f + 1 digits (if f ≠ 0), with "."
    //     inserted before the last f digits. Where m needs zeroes, k ≤ f, a is "0" and b is the zeroes and m.
    let k = digits.len();
    let mut result = NumberString::default();
    result.push_bytes(s.as_bytes());
    if fraction_digit_count == 0 {
        result.push_bytes(digits);
    } else if k <= fraction_digit_count {
        result.push_bytes(b"0.");
        result.push_zeros(fraction_digit_count - k);
        result.push_bytes(digits);
    } else {
        let (whole, fraction) = digits.split_at(k - fraction_digit_count);
        result.push_bytes(whole);
        result.push_bytes(b".");
        result.push_bytes(fraction);
    }

    Some(result)
}

/// What toExponential, toFixed and toPrecision make once their arguments are validated, kept inline: a sign and at
/// most 121 digits and a decimal point (toFixed of an x below 10^21 with at most 100 fraction digits), or at most 101
/// digits, a decimal point and an exponent of at most three digits.
pub struct NumberString {
    bytes: [u8; 128],
    length: usize,
}

impl Default for NumberString {
    fn default() -> Self {
        Self {
            bytes: [0; 128],
            length: 0,
        }
    }
}

impl NumberString {
    fn push_bytes(&mut self, ascii: &[u8]) {
        self.bytes[self.length..self.length + ascii.len()].copy_from_slice(ascii);
        self.length += ascii.len();
    }

    fn push_zeros(&mut self, count: usize) {
        self.bytes[self.length..self.length + count].fill(b'0');
        self.length += count;
    }

    /// Appends "e", the sign and the digits of the decimal representation of the exponent.
    fn push_exponent(&mut self, sign: u8, digits: u32) {
        self.push_bytes(&[b'e', sign]);
        self.push_bytes(write_digits(u64::from(digits), 10, &mut [0; 10]));
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

impl core::ops::Deref for NumberString {
    type Target = str;

    fn deref(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).expect("the digit generation writes ASCII")
    }
}

/// Writes the digits of `number` to the end of `buffer` and returns the occupied slice.
fn write_digits(mut number: u64, radix: u32, buffer: &mut [u8]) -> &[u8] {
    let radix = u64::from(radix);
    let mut start = buffer.len();
    loop {
        start -= 1;
        buffer[start] = DIGITS[(number % radix) as usize];
        number /= radix;
        if number == 0 {
            break;
        }
    }
    &buffer[start..]
}

/// 21.1.3.5 Number.prototype.toPrecision ( precision ), https://tc39.es/ecma262/#sec-number.prototype.toprecision
/// Steps 6-14, for a finite x and a p from 1 to 100.
pub fn to_precision(number: f64, precision: u32) -> NumberString {
    debug_assert!(number.is_finite());
    debug_assert!((1..=100).contains(&precision));

    let precision_as_exponent = precision as i32;

    // 6. Set x to ℝ(x).
    let mut number = number;

    // 7. Let s be the empty String.
    let mut result = NumberString::default();

    let mut number_string = NumberString::default();
    let exponent;

    // 8. If x < 0, then
    if number < 0.0 {
        // a. Set s to the code unit 0x002D (HYPHEN-MINUS).
        result.push_bytes(b"-");

        // b. Set x to -x.
        number = -number;
    }

    // 9. If x = 0, then
    if number == 0.0 {
        // a. Let m be the String value consisting of p occurrences of the code unit 0x0030 (DIGIT ZERO).
        number_string.push_zeros(precision as usize);

        // b. Let e be 0.
        exponent = 0;
    }
    // 10. Else,
    else {
        // a. Let e and n be integers such that 10^(p-1) ≤ n < 10^p and for which n × 10^(e-p+1) - x is as close to zero
        //    as possible. If there are two such sets of e and n, pick the e and n for which n × 10^(e-p+1) is larger.
        let result_digits = compute_significand_and_exponent_with_precision(number, precision_as_exponent);
        exponent = result_digits.exponent;

        // b. Let m be the String value consisting of the digits of the decimal representation of n (in order, with no
        //    leading zeroes).
        result_digits.significand.write_to(&mut number_string);
        let number_string = number_string.as_bytes();

        // c. If e < -6 or e ≥ p, then
        if exponent < -6 || exponent >= precision_as_exponent {
            // i. Assert: e ≠ 0.
            assert!(exponent != 0);

            // ii. If p ≠ 1, then
            if precision != 1 {
                // 1. Let a be the first code unit of m.
                // 2. Let b be the other p - 1 code units of m.
                // 3. Set m to the string-concatenation of a, ".", and b.
                result.push_bytes(&number_string[..1]);
                result.push_bytes(b".");
                result.push_bytes(&number_string[1..]);
            } else {
                result.push_bytes(number_string);
            }

            // iii. If e > 0, then
            //      1. Let c be the code unit 0x002B (PLUS SIGN).
            // iv. Else,
            //     1. Assert: e < 0.
            //     2. Let c be the code unit 0x002D (HYPHEN-MINUS).
            //     3. Set e to -e.
            let (exponent_sign, exponent_digits) = exponent_sign_and_digits(exponent);

            // v. Let d be the String value consisting of the digits of the decimal representation of e (in order, with no leading zeroes).
            // vi. Return the string-concatenation of s, m, the code unit 0x0065 (LATIN SMALL LETTER E), c, and d.
            result.push_exponent(exponent_sign, exponent_digits);
            return result;
        }
    }
    let number_string = number_string.as_bytes();

    // 11. If e = p - 1, return the string-concatenation of s and m.
    if exponent == precision_as_exponent - 1 {
        result.push_bytes(number_string);
        return result;
    }

    // 12. If e ≥ 0, then
    if exponent >= 0 {
        // a. Set m to the string-concatenation of the first e + 1 code units of m, the code unit 0x002E (FULL STOP), and the remaining p - (e + 1) code units of m.
        let (first, remaining) = number_string.split_at(exponent.unsigned_abs() as usize + 1);
        result.push_bytes(first);
        result.push_bytes(b".");
        result.push_bytes(remaining);
    }
    // 13. Else,
    else {
        // a. Set m to the string-concatenation of the code unit 0x0030 (DIGIT ZERO), the code unit 0x002E (FULL STOP), -(e + 1) occurrences of the code unit 0x0030 (DIGIT ZERO), and the String m.
        result.push_bytes(b"0.");
        result.push_zeros((exponent + 1).unsigned_abs() as usize);
        result.push_bytes(number_string);
    }

    // 14. Return the string-concatenation of s and m.
    result
}

/// 21.1.3.6 Number.prototype.toString ( [ radix ] ), https://tc39.es/ecma262/#sec-number.prototype.tostring
/// Step 6, for a radixMV from 2 to 36 other than 10, which step 5 handles with ToString.
pub fn to_string_with_radix(number: f64, radix: u32) -> Utf16String {
    debug_assert!((2..=36).contains(&radix) && radix != 10);

    // 6. Return the String representation of this Number value using the radix specified by radixMV. Letters a-z are used for digits with values 10 through 35. The precise algorithm is implementation-defined, however the algorithm should be a generalization of that specified in 6.1.6.1.20.
    if number == f64::INFINITY {
        return Utf16String::from_ascii(b"Infinity");
    }
    if number == f64::NEG_INFINITY {
        return Utf16String::from_ascii(b"-Infinity");
    }
    if number.is_nan() {
        return Utf16String::from_ascii(b"NaN");
    }
    if number == 0.0 {
        return Utf16String::from_ascii(b"0");
    }

    let mut number = number;
    let negative = number < 0.0;
    if negative {
        number *= -1.0;
    }

    let mut int_part = number.floor();
    let mut fractional_digits: Vec<u32> = Vec::new();

    if number != int_part {
        let decomposition = decompose_double(number);
        assert!(decomposition.exponent < 0);

        // NB: At powers of two above the smallest normal value, the preceding double is half as far away as the next.
        //     Scale by four in that case, or by two otherwise, so both rounding boundaries are integers.
        let asymmetric_boundaries = decomposition.significand == (1 << 52) && decomposition.exponent > -1074;
        let scale = if asymmetric_boundaries { 2u32 } else { 1 };
        let denominator = BigUint::one() << (decomposition.exponent.unsigned_abs() + scale);
        let mut remainder = (BigUint::from(decomposition.significand) << scale) % &denominator;
        let mut lower_boundary = BigUint::one();
        let mut upper_boundary = BigUint::from(if asymmetric_boundaries { 2u32 } else { 1 });
        let inclusive_boundaries = decomposition.significand & 1 == 0;
        let mut significand_is_odd = (int_part as u64) & 1 != 0;

        // NB: Generate digits until truncating or rounding up produces a value that rounds back to the input double.
        //     Exact arithmetic preserves the rounding boundaries even for subnormal inputs and non-binary radices.
        loop {
            let (quotient, division_remainder) = (remainder * radix).div_rem(&denominator);
            let digit = quotient.to_u32().expect("a digit is below the radix");
            assert!(digit < radix);
            fractional_digits.push(digit);
            // NB: For odd radices, the parity depends on all digits, including the integer part.
            significand_is_odd = ((radix & 1 != 0) && significand_is_odd) != (digit & 1 != 0);
            remainder = division_remainder;
            lower_boundary *= radix;
            upper_boundary *= radix;

            let can_round_down = remainder < lower_boundary || (inclusive_boundaries && remainder == lower_boundary);
            let upper_candidate = &remainder + &upper_boundary;
            let can_round_up =
                upper_candidate > denominator || (inclusive_boundaries && upper_candidate == denominator);
            if !can_round_down && !can_round_up {
                continue;
            }

            let twice_remainder = &remainder << 1u32;
            let round_up = can_round_up
                && (!can_round_down
                    || twice_remainder > denominator
                    || (twice_remainder == denominator && significand_is_odd));
            if round_up {
                while fractional_digits.last() == Some(&(radix - 1)) {
                    fractional_digits.pop();
                }
                match fractional_digits.last_mut() {
                    Some(last) => *last += 1,
                    None => int_part += 1.0,
                }
            }
            while fractional_digits.last() == Some(&0) {
                fractional_digits.pop();
            }
            break;
        }
    }

    // NB: The integer part is converted exactly, as dividing a double by the radix rounds once it has more bits than
    //     the quotient can hold.
    let mut buffer = [0; u64::BITS as usize];
    let big_integer_digits;
    let integer_digits = if int_part < U64_LIMIT {
        write_digits(int_part as u64, radix, &mut buffer)
    } else {
        big_integer_digits = BigUint::from_f64(int_part)
            .expect("the integer part is finite")
            .to_str_radix(radix);
        big_integer_digits.as_bytes()
    };

    let sign_length = usize::from(negative);
    let length =
        sign_length + integer_digits.len() + usize::from(!fractional_digits.is_empty()) + fractional_digits.len();
    Utf16String::from_ascii_with(length, |bytes| {
        if negative {
            bytes[0] = b'-';
        }
        let (integer, fraction) = bytes[sign_length..].split_at_mut(integer_digits.len());
        integer.copy_from_slice(integer_digits);
        if let Some((point, digits)) = fraction.split_first_mut() {
            *point = b'.';
            for (byte, digit) in digits.iter_mut().zip(fractional_digits) {
                *byte = DIGITS[digit as usize];
            }
        }
    })
}
