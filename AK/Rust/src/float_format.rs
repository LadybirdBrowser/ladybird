/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Floats as AK formats them.

/// `value` as AK formats it with "{}".
pub fn format_f32(value: f32) -> String {
    format_shortest(
        value,
        value.is_nan(),
        value.is_infinite(),
        value == 0.0,
        value < 0.0,
        |digits| digits.parse::<f32>() == Ok(value.abs()),
    )
}

/// `value` as AK formats it with "{}".
pub fn format_f64(value: f64) -> String {
    format_shortest(
        value,
        value.is_nan(),
        value.is_infinite(),
        value == 0.0,
        value < 0.0,
        |digits| digits.parse::<f64>() == Ok(value.abs()),
    )
}

/// `round_trips` tells whether the given digits in scientific notation read back as the magnitude of `value`.
fn format_shortest<T: core::fmt::LowerExp + core::ops::Neg<Output = T> + Copy>(
    value: T,
    is_nan: bool,
    is_infinite: bool,
    is_zero: bool,
    is_negative: bool,
    round_trips: impl Fn(&str) -> bool,
) -> String {
    let magnitude = if is_negative { -value } else { value };
    if is_nan {
        return "nan".to_string();
    }
    if is_infinite {
        return if is_negative {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    if is_zero {
        return "0".to_string();
    }
    // AK breaks a tie between equally short digits toward the even significand, as `{:.*e}` does.
    let shortest = format!("{magnitude:e}");
    let significant_digits = shortest
        .split_once('e')
        .expect("Rust scientific formatting always contains an exponent")
        .0
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    let mut shortest_scientific = format!("{:.*e}", significant_digits - 1, magnitude);
    if !round_trips(&shortest_scientific) {
        shortest_scientific = shortest;
    }
    let (mantissa_text, exponent_text) = shortest_scientific
        .split_once('e')
        .expect("Rust scientific formatting always contains an exponent");
    let mantissa_digits: String = mantissa_text.chars().filter(|c| *c != '.').collect();
    let decimal_exponent: i32 = exponent_text.parse().expect("exponent is an integer");
    let exponent = decimal_exponent - (mantissa_digits.len() as i32 - 1);
    let n = exponent + mantissa_digits.len() as i32;
    let sign = if is_negative { "-" } else { "" };

    if !(-5..=21).contains(&n) {
        let exponent_sign = if n < 0 { '-' } else { '+' };
        let exponent_magnitude = (n - 1).abs();
        if mantissa_digits.len() == 1 {
            return format!("{sign}{mantissa_digits}e{exponent_sign}{exponent_magnitude}");
        }
        return format!(
            "{sign}{}.{}e{exponent_sign}{exponent_magnitude}",
            &mantissa_digits[..1],
            &mantissa_digits[1..]
        );
    }

    let mut text = String::from(sign);
    if exponent >= 0 {
        text.push_str(&mantissa_digits);
        for _ in 0..exponent {
            text.push('0');
        }
    } else if n > 0 {
        text.push_str(&mantissa_digits[..n as usize]);
        text.push('.');
        text.push_str(&mantissa_digits[n as usize..]);
    } else {
        text.push_str("0.");
        for _ in 0..(-n) {
            text.push('0');
        }
        text.push_str(&mantissa_digits);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::format_f32;

    #[test]
    fn floats_format_as_ak_does() {
        assert_eq!(format_f32(0.8660254), "0.8660254");
        assert_eq!(format_f32(0.5), "0.5");
        assert_eq!(format_f32(20.0), "20");
        assert_eq!(format_f32(1.5), "1.5");
        assert_eq!(format_f32(-1.5), "-1.5");
        assert_eq!(format_f32(0.0), "0");
        assert_eq!(format_f32(-0.0), "0");
        assert_eq!(format_f32(100000.0), "100000");
        assert_eq!(format_f32(0.001), "0.001");
        assert_eq!(format_f32(1e-7), "1e-7");
        assert_eq!(format_f32(1.5e22), "1.5e+22");
        assert_eq!(format_f32(f32::INFINITY), "inf");
        assert_eq!(format_f32(f32::NEG_INFINITY), "-inf");
    }

    #[test]
    fn floats_break_ties_toward_the_even_significand() {
        assert_eq!(format_f32(134.390625), "134.39062");
        assert_eq!(format_f32(33555510.0), "33555510");
    }

    #[test]
    fn floats_read_back_as_themselves() {
        assert_eq!(format_f32(f32::from_bits(0x6b00_0000)), "1.5474251e+26");
        assert_eq!(format_f32(f32::from_bits(0x0f80_0000)), "1.2621775e-29");
        assert_eq!(format_f32(f32::from_bits(0x6c80_0000)), "1.2379401e+27");
    }
}
