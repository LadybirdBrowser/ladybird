/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The common microsyntaxes of HTML that the rendering of elements parses their attributes with, as HTML/Numbers.cpp
//! and HTML/Parser/HTMLParser.cpp parse them.
//! https://html.spec.whatwg.org/multipage/common-microsyntaxes.html

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::named_colors::named_color_from_name;

/// The code units of an attribute value, which the parsers here read one at a time.
pub(crate) type CodeUnits = SmallVec<[u16; 32]>;

/// The code units of `string`.
pub(crate) fn code_units(string: Utf16StringUnits<'_>) -> CodeUnits {
    match string {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().map(|&unit| u16::from(unit)).collect()
        }
        Utf16StringUnits::Utf16(units) => units.into(),
    }
}

/// https://infra.spec.whatwg.org/#ascii-whitespace
pub(crate) fn is_ascii_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// https://infra.spec.whatwg.org/#ascii-digit
pub(crate) fn is_ascii_digit(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

/// https://infra.spec.whatwg.org/#ascii-hex-digit
fn is_ascii_hex_digit(unit: u16) -> bool {
    is_ascii_digit(unit)
        || (u16::from(b'a')..=u16::from(b'f')).contains(&unit)
        || (u16::from(b'A')..=u16::from(b'F')).contains(&unit)
}

/// Steps 1 to 8 of the rules for parsing integers: the ASCII digits, with the sign before them if there is one.
fn parse_integer_digits(input: &[u16]) -> Option<&[u16]> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    // 3. Let sign have the value "positive".
    // NB: The sign is collected with the digits, see step 6.

    // 4. Skip ASCII whitespace within input given position.
    let mut position = input.iter().position(|&unit| !is_ascii_whitespace(unit))?;

    // 5. If position is past the end of input, return an error.
    // NB: The position() above failed for that.

    // 6. If the character indicated by position (the first character) is a U+002D HYPHEN-MINUS character (-):
    // NB: The sign, a U+002D HYPHEN-MINUS or a U+002B PLUS SIGN character, is collected with the digits of step 8, and
    //     converting them handles it.
    let start = position;
    if input[position] == u16::from(b'-') || input[position] == u16::from(b'+') {
        position += 1;
    }

    // 7. If the character indicated by position is not an ASCII digit, then return an error.
    if !input.get(position).is_some_and(|&unit| is_ascii_digit(unit)) {
        return None;
    }

    // 8. Collect a sequence of code points that are ASCII digits from input given position, and interpret the
    //    resulting sequence as a base-ten integer. Let value be that integer.
    while input.get(position).is_some_and(|&unit| is_ascii_digit(unit)) {
        position += 1;
    }
    Some(&input[start..position])
}

/// The value of the digits of an integer, with the sign before them if there is one, or None where it does not fit
/// into an i64, as AK's to_number<i64>() converts them.
pub(crate) fn integer_digits_value(digits: &[u16]) -> Option<i64> {
    let (is_negative, digits) = match digits.first() {
        Some(&unit) if unit == u16::from(b'-') => (true, &digits[1..]),
        Some(&unit) if unit == u16::from(b'+') => (false, &digits[1..]),
        _ => (false, digits),
    };
    let mut value: i64 = 0;
    for &unit in digits {
        let digit = i64::from(unit - u16::from(b'0'));
        value = value.checked_mul(10)?;
        value = if is_negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
    }
    Some(value)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
/// NB: As in HTML/Numbers.cpp, a value that does not fit into an i32 is an error.
pub(crate) fn parse_integer(input: &[u16]) -> Option<i32> {
    // 9. If sign is "positive", return value, otherwise return the result of subtracting value from zero.
    i32::try_from(integer_digits_value(parse_integer_digits(input)?)?).ok()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
/// NB: As in HTML/Numbers.cpp, which checks step 4 on the digits: a value of a U+002D HYPHEN-MINUS character followed by
///     a zero is not less than zero, whatever digits follow, and is taken as an i64 cast to u32, and a value above
///     u32::MAX is an error.
pub(crate) fn parse_non_negative_integer(input: &[u16]) -> Option<u32> {
    // 1. Let input be the string being parsed.
    // 2. Let value be the result of parsing input using the rules for parsing integers.
    let digits = parse_integer_digits(input)?;

    // 3. If value is an error, return an error.
    // 4. If value is less than zero, return an error.
    if digits.len() > 1 && digits[0] == u16::from(b'-') && digits[1] != u16::from(b'0') {
        return None;
    }

    // 5. Return value.
    let value = integer_digits_value(digits)?;
    if value > i64::from(u32::MAX) {
        return None;
    }
    Some(value as u32)
}

/// A dimension value, which the rules for parsing dimension values return.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Dimension {
    Length(f64),
    Percentage(f64),
}

/// The largest length in CSS pixels that a dimension value can be, as CSSPixels::max_dimension_value has it.
const MAX_DIMENSION_VALUE: f64 = 17895700.0;

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values
pub(crate) fn parse_dimension_value(input: &[u16]) -> Option<Dimension> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a position variable for input, initially pointing at the start of input.
    let mut position = 0;

    // 3. Skip ASCII whitespace within input given position.
    while input.get(position).is_some_and(|&unit| is_ascii_whitespace(unit)) {
        position += 1;
    }

    // 4. If position is past the end of input or the code point at position within input is not an ASCII digit,
    //    then return failure.
    if !input.get(position).is_some_and(|&unit| is_ascii_digit(unit)) {
        return None;
    }

    // 5. Collect a sequence of code points that are ASCII digits from input given position,
    //    and interpret the resulting sequence as a base-ten integer. Let value be that number.
    let mut integer_value = 0.0;
    while let Some(&unit) = input.get(position).filter(|&&unit| is_ascii_digit(unit)) {
        integer_value = integer_value * 10.0 + f64::from(unit - u16::from(b'0'));
        position += 1;
    }
    // NB: A length is clamped to the largest one layout can hold, as in HTML/Parser/HTMLParser.cpp.
    let mut value = integer_value.min(MAX_DIMENSION_VALUE);

    // 6. If position is past the end of input, then return value as a length.
    let Some(&unit) = input.get(position) else {
        return Some(Dimension::Length(value));
    };

    // 7. If the code point at position within input is U+002E (.), then:
    if unit == u16::from(b'.') {
        // 1. Advance position by 1.
        position += 1;

        // 2. If position is past the end of input or the code point at position within input is not an ASCII digit,
        //    then return the current dimension value with value, input, and position.
        if !input.get(position).is_some_and(|&unit| is_ascii_digit(unit)) {
            return Some(current_dimension_value(value, input, position));
        }

        // 3. Let divisor have the value 1.
        let mut divisor = 1.0;

        // 4. While true:
        loop {
            // 1. Multiply divisor by ten.
            divisor *= 10.0;

            // 2. Add the value of the code point at position within input,
            //    interpreted as a base-ten digit (0..9) and divided by divisor, to value.
            value += f64::from(input[position] - u16::from(b'0')) / divisor;

            // 3. Advance position by 1.
            position += 1;

            // 4. If position is past the end of input, then return value as a length.
            let Some(&unit) = input.get(position) else {
                return Some(Dimension::Length(value));
            };

            // 5. If the code point at position within input is not an ASCII digit, then break.
            if !is_ascii_digit(unit) {
                break;
            }
        }
    }

    // 8. Return the current dimension value with value, input, and position.
    Some(current_dimension_value(value, input, position))
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#current-dimension-value
fn current_dimension_value(value: f64, input: &[u16], position: usize) -> Dimension {
    // 1. If position is past the end of input, then return value as a length.
    // 2. If the code point at position within input is U+0025 (%), then return value as a percentage.
    // 3. Return value as a length.
    if input.get(position) == Some(&u16::from(b'%')) {
        Dimension::Percentage(value)
    } else {
        Dimension::Length(value)
    }
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-legacy-colour-value
/// The red, green, blue and alpha of the color.
pub(crate) fn parse_legacy_color_value(input: &[u16]) -> Option<[u8; 4]> {
    // 1. If input is the empty string, then return failure.
    if input.is_empty() {
        return None;
    }

    // 2. Strip leading and trailing ASCII whitespace from input.
    let start = input
        .iter()
        .position(|&unit| !is_ascii_whitespace(unit))
        .unwrap_or(input.len());
    let end = input
        .iter()
        .rposition(|&unit| !is_ascii_whitespace(unit))
        .map_or(start, |end| end + 1);
    let input = &input[start..end];

    // 3. If input is an ASCII case-insensitive match for "transparent", then return failure.
    let is_ascii_case_insensitive_match = |string: &str| {
        input.len() == string.len()
            && input
                .iter()
                .zip(string.bytes())
                .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
    };
    if is_ascii_case_insensitive_match("transparent") {
        return None;
    }

    // 4. If input is an ASCII case-insensitive match for one of the named colors, then return the CSS color
    //    corresponding to that keyword. [CSSCOLOR]
    if let Some(color) = named_color_from_name(TokenizerInput::Utf16(input)) {
        return Some(color);
    }

    let hex_nibble = |unit: u16| -> u8 {
        let unit = unit as u8;
        match unit {
            b'0'..=b'9' => unit - b'0',
            b'a'..=b'f' => unit - b'a' + 10,
            _ => unit - b'A' + 10,
        }
    };

    // 5. If input's code point length is four, and the first character in input is U+0023 (#), and the last three
    //    characters of input are all ASCII hex digits, then:
    // NB: As in HTML/Parser/HTMLParser.cpp, the length is counted in code units.
    if input.len() == 4 && input[0] == u16::from(b'#') && input[1..].iter().all(|&unit| is_ascii_hex_digit(unit)) {
        // 1. Let result be a CSS color.
        // 2. Interpret the second character of input as a hexadecimal digit; let the red component of result be the
        //    resulting number multiplied by 17.
        // 3. Interpret the third character of input as a hexadecimal digit; let the green component of result be the
        //    resulting number multiplied by 17.
        // 4. Interpret the fourth character of input as a hexadecimal digit; let the blue component of result be the
        //    resulting number multiplied by 17.
        // 5. Return result.
        return Some([
            hex_nibble(input[1]) * 17,
            hex_nibble(input[2]) * 17,
            hex_nibble(input[3]) * 17,
            0xFF,
        ]);
    }

    // 6. Replace any code points greater than U+FFFF in input (i.e., any characters that are not in the basic
    //    multilingual plane) with "00".
    let mut replaced: CodeUnits = SmallVec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let unit = input[index];
        if (0xD800..0xDC00).contains(&unit) && input.get(index + 1).is_some_and(|next| (0xDC00..0xE000).contains(next))
        {
            replaced.extend_from_slice(&[u16::from(b'0'), u16::from(b'0')]);
            index += 2;
        } else {
            replaced.push(unit);
            index += 1;
        }
    }

    // 7. If input's code point length is greater than 128, truncate input, leaving only the first 128 characters.
    replaced.truncate(128);

    // 8. If the first character in input is U+0023 (#), then remove it.
    let input = match replaced.first() {
        Some(&unit) if unit == u16::from(b'#') => &replaced[1..],
        _ => &replaced[..],
    };

    // 9. Replace any character in input that is not an ASCII hex digit with U+0030 (0).
    let mut input: CodeUnits = input
        .iter()
        .map(|&unit| {
            if is_ascii_hex_digit(unit) {
                unit
            } else {
                u16::from(b'0')
            }
        })
        .collect();

    // 10. While input's code point length is zero or not a multiple of three, append U+0030 (0) to input.
    while input.is_empty() || !input.len().is_multiple_of(3) {
        input.push(u16::from(b'0'));
    }

    // 11. Split input into three strings of equal code point length, to obtain three components. Let length be the
    //     code point length that all of those components have (one third the code point length of input).
    let mut length = input.len() / 3;
    let mut components = [&input[..length], &input[length..length * 2], &input[length * 2..]];

    // 12. If length is greater than 8, then remove the leading length-8 characters in each component, and let length
    //     be 8.
    if length > 8 {
        for component in &mut components {
            *component = &component[length - 8..];
        }
        length = 8;
    }

    // 13. While length is greater than two and the first character in each component is U+0030 (0), remove that
    //     character and reduce length by one.
    while length > 2 && components.iter().all(|component| component[0] == u16::from(b'0')) {
        length -= 1;
        for component in &mut components {
            *component = &component[1..];
        }
    }

    // 14. If length is still greater than two, truncate each component, leaving only the first two characters in each.
    // 15. Let result be a CSS color.
    // 16. Interpret the first component as a hexadecimal number; let the red component of result be the resulting
    //     number.
    // 17. Interpret the second component as a hexadecimal number; let the green component of result be the resulting
    //     number.
    // 18. Interpret the third component as a hexadecimal number; let the blue component of result be the resulting
    //     number.
    let to_hex = |component: &[u16]| {
        if length == 1 {
            hex_nibble(component[0])
        } else {
            (hex_nibble(component[0]) << 4) | hex_nibble(component[1])
        }
    };

    // 19. Return result.
    Some([
        to_hex(components[0]),
        to_hex(components[1]),
        to_hex(components[2]),
        0xFF,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(string: &str) -> Vec<u16> {
        string.encode_utf16().collect()
    }

    #[test]
    fn parses_integers_as_html_numbers_does() {
        assert_eq!(parse_integer(&units("  42")), Some(42));
        assert_eq!(parse_integer(&units("+7x")), Some(7));
        assert_eq!(parse_integer(&units("-2147483648")), Some(i32::MIN));
        assert_eq!(parse_integer(&units("2147483648")), None);
        assert_eq!(parse_integer(&units("-")), None);
        assert_eq!(parse_integer(&units("")), None);
        assert_eq!(parse_non_negative_integer(&units("-0")), Some(0));
        assert_eq!(parse_non_negative_integer(&units("-01")), Some(u32::MAX));
        assert_eq!(parse_non_negative_integer(&units("-1")), None);
        assert_eq!(parse_non_negative_integer(&units("4294967295")), Some(u32::MAX));
        assert_eq!(parse_non_negative_integer(&units("4294967296")), None);
    }

    #[test]
    fn parses_dimension_values() {
        assert_eq!(parse_dimension_value(&units(" 10")), Some(Dimension::Length(10.0)));
        assert_eq!(
            parse_dimension_value(&units("10.5%")),
            Some(Dimension::Percentage(10.5))
        );
        assert_eq!(parse_dimension_value(&units("10.%")), Some(Dimension::Percentage(10.0)));
        assert_eq!(parse_dimension_value(&units("10px")), Some(Dimension::Length(10.0)));
        assert_eq!(
            parse_dimension_value(&units("99999999")),
            Some(Dimension::Length(MAX_DIMENSION_VALUE))
        );
        assert_eq!(parse_dimension_value(&units(".5")), None);
        assert_eq!(parse_dimension_value(&units("-1")), None);
    }

    #[test]
    fn parses_legacy_colors() {
        assert_eq!(parse_legacy_color_value(&units("RED")), Some([0xff, 0, 0, 0xff]));
        assert_eq!(parse_legacy_color_value(&units("#abc")), Some([0xaa, 0xbb, 0xcc, 0xff]));
        assert_eq!(
            parse_legacy_color_value(&units("chucknorris")),
            Some([0xc0, 0, 0, 0xff])
        );
        assert_eq!(parse_legacy_color_value(&units(" transparent ")), None);
        assert_eq!(parse_legacy_color_value(&units("")), None);
        assert_eq!(parse_legacy_color_value(&units("  ")), Some([0, 0, 0, 0xff]));
        assert_eq!(parse_legacy_color_value(&units("\u{1D11E}1")), Some([0, 0, 1, 0xff]));
    }
}
