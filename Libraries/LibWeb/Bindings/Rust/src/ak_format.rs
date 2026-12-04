/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Numbers in the messages of exceptions and in attribute values, written as LibWeb's C++ wrote them.

use core::fmt::{self, LowerExp, Write};

/// ASCII text written into a buffer on the stack, for text whose length is bounded, such as that of numbers.
pub(crate) struct AsciiBuffer<const CAPACITY: usize> {
    bytes: [u8; CAPACITY],
    length: usize,
}

impl<const CAPACITY: usize> AsciiBuffer<CAPACITY> {
    pub(crate) const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            length: 0,
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).expect("the buffer holds ASCII text")
    }
}

impl<const CAPACITY: usize> Write for AsciiBuffer<CAPACITY> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.length.checked_add(text.len()).ok_or(fmt::Error)?;
        if end > CAPACITY || !text.is_ascii() {
            return Err(fmt::Error);
        }
        self.bytes[self.length..end].copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

/// Writes the number as AK's formatter writes it for "{}", which the messages of the C++ had: the shortest digits that
/// read back as the number, in the notation of Number::toString() of ECMAScript.
pub(crate) fn write_ak_formatted(out: &mut impl Write, number: impl LowerExp) -> fmt::Result {
    // NB: The scientific notation of a double has at most 17 digits, a sign, a point and a three digit exponent.
    let mut scientific = AsciiBuffer::<32>::new();
    write!(scientific, "{number:e}")?;
    let scientific = scientific.as_str();
    let (sign, scientific) = match scientific.strip_prefix('-') {
        Some(magnitude) => ("-", magnitude),
        None => ("", scientific),
    };
    // NB: AK writes negative zero as zero.
    let sign = if scientific == "0e0" { "" } else { sign };
    // NB: Infinity and NaN have no exponent. AK writes them as "inf" and "nan".
    if scientific == "inf" {
        return write!(out, "{sign}inf");
    }
    if scientific == "NaN" {
        return out.write_str("nan");
    }
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("a number in scientific notation has an exponent");
    let exponent: i32 = exponent.parse().expect("the exponent is an integer");
    // NB: The mantissa has one digit before its point, if it has a point.
    let (first, rest) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digit_count = 1 + i32::try_from(rest.len()).expect("a number has few digits");
    let zeros = |out: &mut dyn Write, count: i32| -> fmt::Result {
        for _ in 0..count {
            out.write_char('0')?;
        }
        Ok(())
    };

    out.write_str(sign)?;
    if !(-6..=20).contains(&exponent) {
        out.write_str(first)?;
        if !rest.is_empty() {
            out.write_char('.')?;
            out.write_str(rest)?;
        }
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        write!(out, "e{exponent_sign}{}", exponent.unsigned_abs())
    } else if exponent < 0 {
        out.write_str("0.")?;
        zeros(out, -exponent - 1)?;
        out.write_str(first)?;
        out.write_str(rest)
    } else if digit_count <= exponent + 1 {
        out.write_str(first)?;
        out.write_str(rest)?;
        zeros(out, exponent + 1 - digit_count)
    } else {
        let (integer, fraction) = rest.split_at(usize::try_from(exponent).expect("the exponent is not negative"));
        out.write_str(first)?;
        out.write_str(integer)?;
        out.write_char('.')?;
        out.write_str(fraction)
    }
}

/// The number as AK's formatter writes it for "{}", see write_ak_formatted().
pub(crate) fn ak_formatted(number: impl LowerExp) -> String {
    let mut text = String::new();
    write_ak_formatted(&mut text, number).expect("a number fits in a string");
    text
}

#[cfg(test)]
mod tests {
    use super::ak_formatted;

    #[test]
    fn numbers_are_formatted_as_ak_formats_them() {
        // NB: What AK's "{}" wrote for these numbers, which a C++ program printed.
        let floats: [(f32, &str); 14] = [
            (-1.0, "-1"),
            (-0.5, "-0.5"),
            (-0.1, "-0.1"),
            (-1e30, "-1e+30"),
            (-1e-7, "-1e-7"),
            (-123_456_789.0, "-123456790"),
            (-3.402_823_5e38, "-3.4028235e+38"),
            (-1.175_494_4e-38, "-1.1754944e-38"),
            (-0.333_333_3, "-0.3333333"),
            (-16_777_217.0, "-16777216"),
            (-1e7, "-10000000"),
            (-1e16, "-10000000000000000"),
            (-100_000.0, "-100000"),
            (-0.0001, "-0.0001"),
        ];
        for (number, formatted) in floats {
            assert_eq!(ak_formatted(number), formatted);
        }
        assert_eq!(ak_formatted(f32::INFINITY), "inf");
        assert_eq!(ak_formatted(f32::NEG_INFINITY), "-inf");
        assert_eq!(ak_formatted(f32::NAN), "nan");
        assert_eq!(ak_formatted(-0.0_f32), "0");
        assert_eq!(ak_formatted(0.0_f32), "0");
        let doubles: [(f64, &str); 10] = [
            (-1.0, "-1"),
            (-0.1, "-0.1"),
            (-1e300, "-1e+300"),
            (-1e-7, "-1e-7"),
            (-123_456_789.123, "-123456789.123"),
            (-1e21, "-1e+21"),
            (-1e22, "-1e+22"),
            (-0.0001, "-0.0001"),
            (-1e16, "-10000000000000000"),
            (-1e17, "-100000000000000000"),
        ];
        for (number, formatted) in doubles {
            assert_eq!(ak_formatted(number), formatted);
        }
    }
}
