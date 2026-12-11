/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The common microsyntaxes of HTML that the rendering of elements parses their attributes with, as HTML/Numbers.cpp
//! and HTML/Parser/HTMLParser.cpp parse them.
//! https://html.spec.whatwg.org/multipage/common-microsyntaxes.html

use core::ffi::c_void;

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::named_colors::named_color_from_name;
use crate::dom::character_data::units_of_view;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;
use libwebcommon_rust::infra::strings::strip_leading_and_trailing_ascii_whitespace;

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
pub(crate) fn parse_integer_digits<T: Copy + Into<u16>>(input: &[T]) -> Option<&[T]> {
    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    // 3. Let sign have the value "positive".
    // NB: The sign is collected with the digits, see step 6.

    // 4. Skip ASCII whitespace within input given position.
    let mut position = input.iter().position(|&unit| !is_ascii_whitespace(unit.into()))?;

    // 5. If position is past the end of input, return an error.
    // NB: The position() above failed for that.

    // 6. If the character indicated by position (the first character) is a U+002D HYPHEN-MINUS character (-):
    // NB: The sign, a U+002D HYPHEN-MINUS or a U+002B PLUS SIGN character, is collected with the digits of step 8, and
    //     converting them handles it.
    let start = position;
    if matches!(Into::<u16>::into(input[position]), 0x2D | 0x2B) {
        position += 1;
    }

    // 7. If the character indicated by position is not an ASCII digit, then return an error.
    if !input.get(position).is_some_and(|&unit| is_ascii_digit(unit.into())) {
        return None;
    }

    // 8. Collect a sequence of code points that are ASCII digits from input given position, and interpret the
    //    resulting sequence as a base-ten integer. Let value be that integer.
    while input.get(position).is_some_and(|&unit| is_ascii_digit(unit.into())) {
        position += 1;
    }
    Some(&input[start..position])
}

/// The value of the digits of an integer, with the sign before them if there is one, or None where it does not fit
/// into an i64, as AK's to_number<i64>() converts them.
pub(crate) fn integer_digits_value<T: Copy + Into<u16>>(digits: &[T]) -> Option<i64> {
    let (is_negative, digits) = match digits.first() {
        Some(&unit) if Into::<u16>::into(unit) == u16::from(b'-') => (true, &digits[1..]),
        Some(&unit) if Into::<u16>::into(unit) == u16::from(b'+') => (false, &digits[1..]),
        _ => (false, digits),
    };
    let mut value: i64 = 0;
    for &unit in digits {
        let digit = i64::from(Into::<u16>::into(unit) - u16::from(b'0'));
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
pub(crate) fn parse_integer<T: Copy + Into<u16>>(input: &[T]) -> Option<i32> {
    // 9. If sign is "positive", return value, otherwise return the result of subtracting value from zero.
    i32::try_from(integer_digits_value(parse_integer_digits(input)?)?).ok()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
/// NB: As parse_integer(), reading the code units of `string` in place rather than copying them first.
pub(crate) fn parse_integer_units(string: Utf16StringUnits<'_>) -> Option<i32> {
    i32::try_from(integer_value_of_units(string)?).ok()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
/// NB: As in HTML/Numbers.cpp, which checks step 4 on the digits, and where a value above u32::MAX is an error.
pub(crate) fn parse_non_negative_integer<T: Copy + Into<u16>>(input: &[T]) -> Option<u32> {
    // 1. Let input be the string being parsed.
    // 2. Let value be the result of parsing input using the rules for parsing integers.
    let digits = parse_integer_digits(input)?;

    // 3. If value is an error, return an error.
    // 4. If value is less than zero, return an error.
    if let Some((&sign, rest)) = digits.split_first()
        && Into::<u16>::into(sign) == u16::from(b'-')
        && rest.iter().any(|&digit| Into::<u16>::into(digit) != u16::from(b'0'))
    {
        return None;
    }

    // 5. Return value.
    let value = integer_digits_value(digits)?;
    u32::try_from(value).ok()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
/// NB: As parse_non_negative_integer(), reading the code units of `string` in place rather than copying them first. A
///     value of zero with a sign is not less than zero there either.
pub(crate) fn parse_non_negative_integer_units(string: Utf16StringUnits<'_>) -> Option<u32> {
    u32::try_from(integer_value_of_units(string)?).ok()
}

/// The value of the integer that `string` starts with, as the rules for parsing integers have it, but for its range.
fn integer_value_of_units(string: Utf16StringUnits<'_>) -> Option<i64> {
    match string {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            integer_value_from(units.iter().map(|&unit| u16::from(unit)))
        }
        Utf16StringUnits::Utf16(units) => integer_value_from(units.iter().copied()),
    }
}

fn integer_value_from(mut units: impl Iterator<Item = u16>) -> Option<i64> {
    // NB: The steps are those of parse_integer_digits() and integer_digits_value(), on one code unit at a time.
    let mut unit = units.find(|&unit| !is_ascii_whitespace(unit))?;
    let is_negative = unit == u16::from(b'-');
    if is_negative || unit == u16::from(b'+') {
        unit = units.next()?;
    }
    if !is_ascii_digit(unit) {
        return None;
    }
    let mut value: i64 = 0;
    loop {
        let digit = i64::from(unit - u16::from(b'0'));
        value = value.checked_mul(10)?;
        value = if is_negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
        match units.next() {
            Some(next) if is_ascii_digit(next) => unit = next,
            _ => break,
        }
    }
    Some(value)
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
    parse_dimension_value_and_unclamped_value(input).map(|(dimension, _)| dimension)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values
/// NB: As parse_dimension_value(), also returning the value before a length is clamped.
pub(crate) fn parse_dimension_value_and_unclamped_value<T: Copy + Into<u16>>(input: &[T]) -> Option<(Dimension, f64)> {
    let unit_at = |position: usize| input.get(position).map(|&unit| Into::<u16>::into(unit));
    // 1. Let input be the string being parsed.
    // 2. Let position be a position variable for input, initially pointing at the start of input.
    let mut position = 0;

    // 3. Skip ASCII whitespace within input given position.
    while unit_at(position).is_some_and(is_ascii_whitespace) {
        position += 1;
    }

    // 4. If position is past the end of input or the code point at position within input is not an ASCII digit,
    //    then return failure.
    if !unit_at(position).is_some_and(is_ascii_digit) {
        return None;
    }

    // 5. Collect a sequence of code points that are ASCII digits from input given position,
    //    and interpret the resulting sequence as a base-ten integer. Let value be that number.
    let mut integer_value = 0.0;
    while let Some(unit) = unit_at(position).filter(|&unit| is_ascii_digit(unit)) {
        integer_value = integer_value * 10.0 + f64::from(unit - u16::from(b'0'));
        position += 1;
    }
    // NB: A length is clamped to the largest one layout can hold.
    let mut unclamped_value = integer_value;
    let mut value = integer_value.min(MAX_DIMENSION_VALUE);

    // 6. If position is past the end of input, then return value as a length.
    let Some(unit) = unit_at(position) else {
        return Some((Dimension::Length(value), unclamped_value));
    };

    // 7. If the code point at position within input is U+002E (.), then:
    if unit == u16::from(b'.') {
        // 1. Advance position by 1.
        position += 1;

        // 2. If position is past the end of input or the code point at position within input is not an ASCII digit,
        //    then return the current dimension value with value, input, and position.
        if !unit_at(position).is_some_and(is_ascii_digit) {
            return Some((current_dimension_value(value, unit_at(position)), unclamped_value));
        }

        // 3. Let divisor have the value 1.
        let mut divisor = 1.0;

        // 4. While true:
        loop {
            // 1. Multiply divisor by ten.
            divisor *= 10.0;

            // 2. Add the value of the code point at position within input,
            //    interpreted as a base-ten digit (0..9) and divided by divisor, to value.
            let fraction =
                f64::from(unit_at(position).expect("the position holds a digit") - u16::from(b'0')) / divisor;
            value += fraction;
            unclamped_value += fraction;

            // 3. Advance position by 1.
            position += 1;

            // 4. If position is past the end of input, then return value as a length.
            let Some(unit) = unit_at(position) else {
                return Some((Dimension::Length(value), unclamped_value));
            };

            // 5. If the code point at position within input is not an ASCII digit, then break.
            if !is_ascii_digit(unit) {
                break;
            }
        }
    }

    // 8. Return the current dimension value with value, input, and position.
    Some((current_dimension_value(value, unit_at(position)), unclamped_value))
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#current-dimension-value
/// NB: This takes the code unit at position, if position is not past the end of input.
fn current_dimension_value(value: f64, unit_at_position: Option<u16>) -> Dimension {
    // 1. If position is past the end of input, then return value as a length.
    // 2. If the code point at position within input is U+0025 (%), then return value as a percentage.
    // 3. Return value as a length.
    if unit_at_position == Some(u16::from(b'%')) {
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
    let input = strip_leading_and_trailing_ascii_whitespace(input);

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

/// The value of `digits`, a non-empty sequence of ASCII digits, as a base-ten number, as AK's to_number<double>()
/// converts it.
fn digits_value<T: Copy + Into<u16>>(digits: &[T]) -> f64 {
    let digits: SmallVec<[u8; 32]> = digits.iter().map(|&unit| Into::<u16>::into(unit) as u8).collect();
    // SAFETY: Every byte is an ASCII digit.
    unsafe { core::str::from_utf8_unchecked(&digits) }
        .parse()
        .expect("a sequence of ASCII digits is a number")
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number
pub(crate) fn is_valid_floating_point_number<T: Copy + Into<u16>>(string: &[T]) -> bool {
    let at = |position: usize| string.get(position).map(|&unit| -> u16 { unit.into() });
    let skip_digits = |mut position: usize| {
        while at(position).is_some_and(is_ascii_digit) {
            position += 1;
        }
        position
    };
    let mut position = 0;

    // 1. Optionally, a U+002D HYPHEN-MINUS character (-).
    if at(position) == Some(u16::from(b'-')) {
        position += 1;
    }

    // 2. One or both of the following, in the given order:
    // 2.1. A series of one or more ASCII digits.
    let leading_digits_start = position;
    position = skip_digits(position);
    let has_leading_digits = position != leading_digits_start;

    // 2.2. Both of the following, in the given order:
    // 2.2.1. A single U+002E FULL STOP character (.).
    if at(position) == Some(u16::from(b'.')) {
        position += 1;
        // 2.2.2. A series of one or more ASCII digits.
        let fraction_digits_start = position;
        position = skip_digits(position);
        if position == fraction_digits_start {
            return false;
        }
    } else if !has_leading_digits {
        // NB: Doesn't begin with digits, doesn't begin with a full stop followed by digits.
        return false;
    }

    // 3. Optionally:
    // 3.1. Either a U+0065 LATIN SMALL LETTER E character (e) or a U+0045 LATIN CAPITAL LETTER E character (E).
    if matches!(at(position), Some(unit) if unit == u16::from(b'e') || unit == u16::from(b'E')) {
        position += 1;
        // 3.2. Optionally, a U+002D HYPHEN-MINUS character (-) or U+002B PLUS SIGN character (+).
        if matches!(at(position), Some(unit) if unit == u16::from(b'-') || unit == u16::from(b'+')) {
            position += 1;
        }

        // 3.3. A series of one or more ASCII digits.
        let exponent_digits_start = position;
        position = skip_digits(position);
        if position == exponent_digits_start {
            return false;
        }
    }
    position == string.len()
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
pub(crate) fn parse_floating_point_number<T: Copy + Into<u16>>(input: &[T]) -> Option<f64> {
    let is_e = |unit: u16| unit == u16::from(b'e') || unit == u16::from(b'E');
    let at = |position: usize| input.get(position).map(|&unit| -> u16 { unit.into() });
    let unit_at = |position: usize| -> u16 { input[position].into() };

    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut position = 0;

    // 3. Let value have the value 1.
    let mut value: f64 = 1.0;

    // 4. Let divisor have the value 1.
    let mut divisor: f64 = 1.0;

    // 5. Let exponent have the value 1.
    let mut exponent: i16 = 1;

    // 6. Skip ASCII whitespace within input given position.
    while at(position).is_some_and(is_ascii_whitespace) {
        position += 1;
    }

    // 7. If position is past the end of input, return an error.
    let mut unit = at(position)?;

    // 8. If the character indicated by position (the first character) is a U+002D HYPHEN-MINUS character (-):
    if unit == u16::from(b'-') {
        // 1. Change value and divisor to −1.
        value = -1.0;
        divisor = -1.0;

        // 2. Advance position to the next character.
        position += 1;

        // 3. If position is past the end of input, return an error.
        unit = at(position)?;
    }
    // Otherwise, if the character indicated by position (the first character) is a U+002B PLUS SIGN character (+):
    else if unit == u16::from(b'+') {
        // 1. Advance position to the next character. (The "+" is ignored, but it is not conforming.)
        position += 1;

        // 2. If position is past the end of input, return an error.
        unit = at(position)?;
    }

    // 9. If the character indicated by position is a U+002E FULL STOP (.), and that is not the last character in
    //    input, and the character after the character indicated by position is an ASCII digit, then set value to zero
    //    and jump to the step labeled fraction.
    let jumps_to_fraction = unit == u16::from(b'.') && at(position + 1).is_some_and(is_ascii_digit);
    if jumps_to_fraction {
        value = 0.0;
    } else {
        // 10. If the character indicated by position is not an ASCII digit, then return an error.
        if !is_ascii_digit(unit) {
            return None;
        }

        // 11. Collect a sequence of code points that are ASCII digits from input given position, and interpret the
        //     resulting sequence as a base-ten integer. Multiply value by that integer.
        let start = position;
        while at(position).is_some_and(is_ascii_digit) {
            position += 1;
        }
        value *= digits_value(&input[start..position]);

        // 12. If position is past the end of input, jump to the step labeled conversion.
    }

    'conversion: {
        if position >= input.len() {
            break 'conversion;
        }

        // 13. Fraction: If the character indicated by position is a U+002E FULL STOP (.), run these substeps:
        if unit_at(position) == u16::from(b'.') {
            // 1. Advance position to the next character.
            position += 1;

            // 2. If position is past the end of input, or if the character indicated by position is not an ASCII
            //    digit, U+0065 LATIN SMALL LETTER E (e), or U+0045 LATIN CAPITAL LETTER E (E), then jump to the step
            //    labeled conversion.
            let Some(unit) = at(position).filter(|&unit| is_ascii_digit(unit) || is_e(unit)) else {
                break 'conversion;
            };

            // 3. If the character indicated by position is a U+0065 LATIN SMALL LETTER E character (e) or a U+0045
            //    LATIN CAPITAL LETTER E character (E), skip the remainder of these substeps.
            if !is_e(unit) {
                loop {
                    // 4. Fraction loop: Multiply divisor by ten.
                    divisor *= 10.0;

                    // 5. Add the value of the character indicated by position, interpreted as a base-ten digit (0..9)
                    //    and divided by divisor, to value.
                    value += f64::from(unit_at(position) - u16::from(b'0')) / divisor;

                    // 6. Advance position to the next character.
                    position += 1;

                    // 7. If position is past the end of input, then jump to the step labeled conversion.
                    // 8. If the character indicated by position is an ASCII digit, jump back to the step labeled
                    //    fraction loop in these substeps.
                    match at(position) {
                        None => break 'conversion,
                        Some(unit) if is_ascii_digit(unit) => continue,
                        Some(_) => break,
                    }
                }
            }
        }

        // 14. If the character indicated by position is U+0065 (e) or a U+0045 (E), then:
        if is_e(unit_at(position)) {
            // 1. Advance position to the next character.
            position += 1;

            // 2. If position is past the end of input, then jump to the step labeled conversion.
            let Some(mut unit) = at(position) else {
                break 'conversion;
            };

            // 3. If the character indicated by position is a U+002D HYPHEN-MINUS character (-):
            if unit == u16::from(b'-') {
                // 1. Change exponent to −1.
                exponent = -1;

                // 2. Advance position to the next character.
                position += 1;

                // 3. If position is past the end of input, then jump to the step labeled conversion.
                let Some(next) = at(position) else {
                    break 'conversion;
                };
                unit = next;
            }
            // Otherwise, if the character indicated by position is a U+002B PLUS SIGN character (+):
            else if unit == u16::from(b'+') {
                // 1. Advance position to the next character.
                position += 1;

                // 2. If position is past the end of input, then jump to the step labeled conversion.
                let Some(next) = at(position) else {
                    break 'conversion;
                };
                unit = next;
            }

            // 4. If the character indicated by position is not an ASCII digit, then jump to the step labeled
            //    conversion.
            if !is_ascii_digit(unit) {
                break 'conversion;
            }

            // 5. Collect a sequence of code points that are ASCII digits from input given position, and interpret the
            //    resulting sequence as a base-ten integer. Multiply exponent by that integer.
            let start = position;
            while at(position).is_some_and(is_ascii_digit) {
                position += 1;
            }
            // NB: Any exponent beyond 1000 makes value overflow to infinity or underflow to zero, so it is clamped
            //     there, as HTML/Numbers.cpp does. This also covers digits that do not fit an i32.
            let magnitude = integer_digits_value(&input[start..position])
                .and_then(|magnitude| i32::try_from(magnitude).ok())
                .unwrap_or(i32::MAX)
                .min(1000);
            exponent *= magnitude as i16;

            // 6. Multiply value by ten raised to the exponentth power.
            // NB: A zero value stays zero for any exponent. The multiplication is skipped, as zero times an infinite
            //     power of ten would be NaN.
            if value != 0.0 {
                value *= ak::math::pow(10.0, f64::from(exponent));
            }
        }
    }

    // 15. Conversion: Let S be the set of finite IEEE 754 double-precision floating-point values except −0, but with
    //     two special values added: 2^1024 and −2^1024.
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 && value.is_sign_negative() {
        return Some(0.0);
    }

    // 16. Let rounded-value be the number in S that is closest to value, selecting the number with an even significand
    //     if there are two equally close values. (The two special values 2^1024 and −2^1024 are considered to have even
    //     significands for this purpose.)
    let rounded_value = value;

    // 17. If rounded-value is 2^1024 or −2^1024, return an error.
    if rounded_value.abs() >= ak::math::pow(2.0, 1024.0) {
        return None;
    }

    // 18. Return rounded-value.
    Some(rounded_value)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-list-of-floating-point-numbers
pub(crate) fn parse_list_of_floating_point_numbers<T: Copy + Into<u16>>(input: &[T]) -> SmallVec<[f64; 8]> {
    let unit_at = |position: usize| -> u16 { input[position].into() };
    let is_delimiter = |unit: u16| is_ascii_whitespace(unit) || unit == u16::from(b',') || unit == u16::from(b';');

    // 1. Let input be the string being parsed.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut position = 0;

    // 3. Let numbers be an initially empty list of floating-point numbers. This list will be the result of this
    //    algorithm.
    let mut numbers = SmallVec::new();

    // 4. Collect a sequence of code points that are ASCII whitespace, U+002C COMMA, or U+003B SEMICOLON characters
    //    from input given position. This skips past any leading delimiters.
    while position < input.len() && is_delimiter(unit_at(position)) {
        position += 1;
    }

    // 5. While position is not past the end of input:
    while position < input.len() {
        // 1. Collect a sequence of code points that are not ASCII whitespace, U+002C COMMA, U+003B SEMICOLON, ASCII
        //    digits, U+002E FULL STOP, or U+002D HYPHEN-MINUS characters from input given position. This skips past
        //    leading garbage.
        while position < input.len() {
            let unit = unit_at(position);
            if is_delimiter(unit) || is_ascii_digit(unit) || unit == u16::from(b'.') || unit == u16::from(b'-') {
                break;
            }
            position += 1;
        }

        // 2. Collect a sequence of code points that are not ASCII whitespace, U+002C COMMA, or U+003B SEMICOLON
        //    characters from input given position, and let unparsed number be the result.
        let start = position;
        while position < input.len() && !is_delimiter(unit_at(position)) {
            position += 1;
        }
        let unparsed_number = &input[start..position];

        // 3. Let number be the result of parsing unparsed number using the rules for parsing floating-point number
        //    values.
        // 4. If number is an error, set number to zero.
        // 5. Append number to numbers.
        numbers.push(parse_floating_point_number(unparsed_number).unwrap_or(0.0));

        // 6. Collect a sequence of code points that are ASCII whitespace, U+002C COMMA, or U+003B SEMICOLON characters
        //    from input given position. This skips past the delimiter.
        while position < input.len() && is_delimiter(unit_at(position)) {
            position += 1;
        }
    }

    // 6. Return numbers.
    numbers
}

/// Runs `latin1` on the code units of the view C++ passes for `latin1`, `utf16` and `length` where it keeps them as
/// Latin-1, and `utf16` where it keeps them as UTF-16, see units_of_view().
///
/// # Safety
///
/// The code units must be live for the call.
#[inline(always)]
unsafe fn with_view<R>(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    on_latin1: impl FnOnce(&[u8]) -> R,
    on_utf16: impl FnOnce(&[u16]) -> R,
) -> R {
    // SAFETY: Guaranteed by the caller.
    match unsafe { units_of_view(latin1, utf16, length) } {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => on_latin1(units),
        Utf16StringUnits::Utf16(units) => on_utf16(units),
    }
}

/// Writes `result` to `value` where it is a value, and answers whether it is.
#[inline(always)]
fn write_result<T>(result: Option<T>, value: &mut T) -> bool {
    match result {
        Some(result) => {
            *value = result;
            true
        }
        None => false,
    }
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
/// Parses the view C++ passes, see with_view(), into `value`, and answers false where it is an error.
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_integer(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    value: &mut i32,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe { with_view(latin1, utf16, length, parse_integer, parse_integer) };
    write_result(result, value)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-negative-integers
/// Parses the view C++ passes, see with_view(), into `value`, and answers false where it is an error.
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_non_negative_integer(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    value: &mut u32,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            parse_non_negative_integer,
            parse_non_negative_integer,
        )
    };
    write_result(result, value)
}

/// The digits that the rules for parsing integers, or with `non_negative`, the rules for parsing non-negative integers,
/// interpret as the integer, with the sign before them if there is one.
fn integer_digits_range<T: Copy + Into<u16>>(input: &[T], non_negative: bool) -> Option<(usize, usize)> {
    let digits = parse_integer_digits(input)?;
    // NB: As in parse_non_negative_integer(), a value of zero with a sign is not less than zero.
    if non_negative
        && let Some((&sign, rest)) = digits.split_first()
        && Into::<u16>::into(sign) == u16::from(b'-')
        && rest.iter().any(|&digit| Into::<u16>::into(digit) != u16::from(b'0'))
    {
        return None;
    }
    // SAFETY: The digits are a subslice of the input.
    let start = unsafe { digits.as_ptr().offset_from(input.as_ptr()) } as usize;
    Some((start, digits.len()))
}

/// The start and the length of the digits in the view C++ passes, see with_view(), that the rules for parsing integers,
/// or with `non_negative`, the rules for parsing non-negative integers, interpret as the integer, with the sign before
/// them if there is one. Answers false where the rules return an error before they interpret the digits.
/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_integer_digits(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    non_negative: bool,
    start: &mut usize,
    digits_length: &mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            |units| integer_digits_range(units, non_negative),
            |units| integer_digits_range(units, non_negative),
        )
    };
    let Some((digits_start, length)) = result else {
        return false;
    };
    *start = digits_start;
    *digits_length = length;
    true
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
/// Parses the view C++ passes, see with_view(), into `value`, and answers false where it is an error.
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_floating_point_number(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    value: &mut f64,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            parse_floating_point_number,
            parse_floating_point_number,
        )
    };
    write_result(result, value)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number
/// Whether the view C++ passes, see with_view(), is a valid floating-point number.
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_is_valid_floating_point_number(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_view(
            latin1,
            utf16,
            length,
            is_valid_floating_point_number,
            is_valid_floating_point_number,
        )
    }
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-list-of-floating-point-numbers
/// Parses the view C++ passes, see with_view(), and runs `append` with `list` and each of the numbers, in order.
///
/// # Safety
///
/// The code units must be live for the call, and `append` must be safe to call with `list`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_list_of_floating_point_numbers(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    list: *mut c_void,
    append: unsafe extern "C" fn(list: *mut c_void, number: f64),
) {
    // SAFETY: Guaranteed by the caller.
    let numbers = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            parse_list_of_floating_point_numbers,
            parse_list_of_floating_point_numbers,
        )
    };
    for number in numbers {
        // SAFETY: Guaranteed by the caller.
        unsafe { append(list, number) };
    }
}

/// The value of the digits that the rules for parsing non-negative integers interpret in `input`, as AK's
/// to_number<i64>() converts them, or an error where the rules return one. The inner none is a value that does not fit
/// into an i64.
fn non_negative_integer_digits_value<T: Copy + Into<u16>>(input: &[T]) -> Option<Option<i64>> {
    let (start, length) = integer_digits_range(input, true)?;
    Some(integer_digits_value(&input[start..start + length]))
}

/// See non_negative_integer_digits_value().
fn non_negative_integer_digits_value_of_units(input: Utf16StringUnits<'_>) -> Option<Option<i64>> {
    match input {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => non_negative_integer_digits_value(units),
        Utf16StringUnits::Utf16(units) => non_negative_integer_digits_value(units),
    }
}

// https://html.spec.whatwg.org/multipage/tables.html#dom-colgroup-span
/// NB: The span of a column or column group element, which the table forming algorithm reads, is the value its span IDL
///     attribute reflects, for its span attribute's value `value`.
pub(crate) fn table_column_span(value: Option<Utf16StringUnits<'_>>) -> u32 {
    // The span IDL attribute must reflect the content attribute of the same name. It is clamped to the range [1, 1000],
    // and its default value is 1.
    fn span<T: Copy + Into<u16>>(input: &[T]) -> u32 {
        let Some((start, length)) = integer_digits_range(input, true) else {
            return 1;
        };
        let digits = &input[start..start + length];
        match integer_digits_value(digits) {
            Some(span) => span.clamp(1, 1000) as u32,
            // NB: If there is no value at this point, its magnitude is larger than i64::MAX. The digits can have a
            //     minus sign in front of leading zeros, and a negative value is clamped to 1 like any other.
            None if digits.first().is_some_and(|&unit| unit.into() == u16::from(b'-')) => 1,
            None => 1000,
        }
    }
    match value {
        None => 1,
        Some(Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units)) => span(units),
        Some(Utf16StringUnits::Utf16(units)) => span(units),
    }
}

/// Step 8 of the algorithm for processing rows: the colspan of a cell whose colspan attribute has the value C++ passes
/// as a view, see with_view(), where `present`, and that has none otherwise.
/// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_table_cell_column_span(
    present: bool,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let value = present.then(|| unsafe { units_of_view(latin1, utf16, length) });
    table_cell_column_span(value)
}

/// Step 8 of the algorithm for processing rows: the colspan of a cell whose colspan attribute has the value `value`.
/// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
pub(crate) fn table_cell_column_span(value: Option<Utf16StringUnits<'_>>) -> u32 {
    // If the current cell has a colspan attribute, then parse that attribute's value, and let colspan be the result.
    // If parsing that value failed, or returned zero, or if the attribute is absent, then let colspan be 1, instead.
    let Some(value) = value else {
        return 1;
    };
    match non_negative_integer_digits_value_of_units(value) {
        None | Some(Some(0)) => 1,
        // NB: If there is no value at this point the value must be larger than i64::MAX, so return the maximum value of
        //     1000.
        Some(None) => 1000,
        // If colspan is greater than 1000, let it be 1000 instead.
        Some(Some(value)) => value.min(1000) as u32,
    }
}

/// Step 9 of the algorithm for processing rows: the rowspan of a cell whose rowspan attribute has the value C++ passes
/// as a view, see with_view(), where `present`, and that has none otherwise.
/// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
///
/// # Safety
///
/// The code units must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_table_cell_row_span(
    present: bool,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let value = present.then(|| unsafe { units_of_view(latin1, utf16, length) });
    table_cell_row_span(value)
}

/// Step 9 of the algorithm for processing rows: the rowspan of a cell whose rowspan attribute has the value `value`.
/// https://html.spec.whatwg.org/multipage/tables.html#algorithm-for-processing-rows
pub(crate) fn table_cell_row_span(value: Option<Utf16StringUnits<'_>>) -> u32 {
    // If the current cell has a rowspan attribute, then parse that attribute's value, and let rowspan be the result.
    // If parsing that value failed or if the attribute is absent, then let rowspan be 1, instead.
    let Some(value) = value else {
        return 1;
    };
    match non_negative_integer_digits_value_of_units(value) {
        None => 1,
        // If rowspan is greater than 65534, let it be 65534 instead.
        // NB: If there is no value at this point the value must be larger than i64::MAX, so return the maximum value of
        //     65534.
        Some(None) => 65534,
        Some(Some(value)) => value.min(65534) as u32,
    }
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
        for input in [
            "  42",
            "+7x",
            "-2147483648",
            "2147483648",
            "-",
            "",
            "-1",
            "\t3",
            "x1",
            "99999999999999999999",
        ] {
            let utf16 = units(input);
            assert_eq!(
                parse_integer_units(Utf16StringUnits::Utf16(&utf16)),
                parse_integer(&utf16),
                "{input}"
            );
            assert_eq!(
                parse_integer_units(Utf16StringUnits::Ascii(input.as_bytes())),
                parse_integer(&utf16),
                "{input}"
            );
        }
        assert_eq!(parse_non_negative_integer(&units("-0")), Some(0));
        assert_eq!(parse_non_negative_integer(&units("-00")), Some(0));
        assert_eq!(parse_non_negative_integer(&units("-01")), None);
        assert_eq!(parse_non_negative_integer(&units("-03")), None);
        assert_eq!(parse_non_negative_integer(&units("-1")), None);
        assert_eq!(parse_non_negative_integer(&units("4294967295")), Some(u32::MAX));
        assert_eq!(parse_non_negative_integer(&units("4294967296")), None);
        for input in [
            "  42",
            "+7x",
            "-0",
            "-00",
            "-01",
            "-1",
            "4294967295",
            "4294967296",
            "x1",
            "",
        ] {
            let utf16 = units(input);
            assert_eq!(
                parse_non_negative_integer_units(Utf16StringUnits::Utf16(&utf16)),
                parse_non_negative_integer(&utf16),
                "{input}"
            );
            assert_eq!(
                parse_non_negative_integer_units(Utf16StringUnits::Ascii(input.as_bytes())),
                parse_non_negative_integer(&utf16),
                "{input}"
            );
        }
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

/// The parts of the input of the shared declarative refresh steps that its steps read before they act on them.
pub(crate) struct DeclarativeRefresh {
    pub(crate) time: u32,
    /// The start and length of urlString within the input, if the input names a URL.
    pub(crate) url: Option<(usize, usize)>,
}

/// https://html.spec.whatwg.org/multipage/semantics.html#shared-declarative-refresh-steps
/// NB: Steps 2 to 11.1, up to the parsing of urlString. None means that the steps return.
pub(crate) fn parse_declarative_refresh<T: Copy + Into<u16>>(input: &[T]) -> Option<DeclarativeRefresh> {
    let unit_at = |position: usize| input.get(position).map(|&unit| Into::<u16>::into(unit));
    let is = |position: usize, ascii: u8| unit_at(position) == Some(u16::from(ascii));
    let skip_while = |position: &mut usize, predicate: &dyn Fn(u16) -> bool| {
        while unit_at(*position).is_some_and(predicate) {
            *position += 1;
        }
    };

    // 2. Let position point at the first code point of input.
    let mut position = 0;

    // 3. Skip ASCII whitespace within input given position.
    skip_while(&mut position, &is_ascii_whitespace);

    // 4. Let time be 0.
    let mut time = 0;

    // 5. Collect a sequence of code points that are ASCII digits from input given position, and let timeString be the result.
    let time_string_start = position;
    skip_while(&mut position, &is_ascii_digit);
    let time_string = &input[time_string_start..position];

    // 6. If timeString is the empty string, then:
    if time_string.is_empty() {
        // 1. If the code point in input pointed to by position is not U+002E (.), then return.
        if !is(position, b'.') {
            return None;
        }
    }

    // 7. Otherwise, set time to the result of parsing timeString using the rules for parsing non-negative integers.
    // FIXME: Since we only collected ASCII digits, this can only fail because of overflow. What do we do when that happens? For now, default to 0.
    if let Some(parsed_time) = parse_non_negative_integer(time_string)
        && parsed_time < i32::MAX as u32
        && (parsed_time as i32).checked_mul(1000).is_some()
    {
        time = parsed_time;
    }

    // 8. Collect a sequence of code points that are ASCII digits and U+002E FULL STOP characters (.) from input given
    //    position. Ignore any collected characters.
    skip_while(&mut position, &|unit| is_ascii_digit(unit) || unit == u16::from(b'.'));

    // 9. Let urlRecord be document's URL.
    // NB: The caller does this.

    // 10. If position is not past the end of input, then:
    if position < input.len() {
        // 1. If the code point in input pointed to by position is not U+003B (;), U+002C (,), or ASCII whitespace, then return.
        if !is(position, b';') && !is(position, b',') && !unit_at(position).is_some_and(is_ascii_whitespace) {
            return None;
        }

        // 2. Skip ASCII whitespace within input given position.
        skip_while(&mut position, &is_ascii_whitespace);

        // 3. If the code point in input pointed to by position is U+003B (;) or U+002C (,), then advance position to the next code point.
        if is(position, b';') || is(position, b',') {
            position += 1;
        }

        // 4. Skip ASCII whitespace within input given position.
        skip_while(&mut position, &is_ascii_whitespace);
    }

    // 11. If position is not past the end of input, then:
    if position >= input.len() {
        return Some(DeclarativeRefresh { time, url: None });
    }

    // 1. Let urlString be the substring of input from the code point at position to the end of the string.
    let mut url_string = (position, input.len() - position);

    // NB: Steps 2 to 7 either jump to the step labeled skip quotes, or to the step labeled parse.
    let mut skip_quotes = true;

    // 2. If the code point in input pointed to by position is U+0055 (U) or U+0075 (u), then advance position to the next code point. Otherwise, jump to the step labeled skip quotes.
    if is(position, b'U') || is(position, b'u') {
        position += 1;

        // 3. If the code point in input pointed to by position is U+0052 (R) or U+0072 (r), then advance position to the next code point. Otherwise, jump to the step labeled parse.
        // 4. If the code point in input pointed to by position is U+004C (L) or U+006C (l), then advance position to the next code point. Otherwise, jump to the step labeled parse.
        // 5. Skip ASCII whitespace within input given position.
        // 6. If the code point in input pointed to by position is U+003D (=), then advance position to the next code point. Otherwise, jump to the step labeled parse.
        // 7. Skip ASCII whitespace within input given position.
        if is(position, b'R') || is(position, b'r') {
            position += 1;
            if is(position, b'L') || is(position, b'l') {
                position += 1;
                skip_while(&mut position, &is_ascii_whitespace);
                if is(position, b'=') {
                    position += 1;
                    skip_while(&mut position, &is_ascii_whitespace);
                } else {
                    skip_quotes = false;
                }
            } else {
                skip_quotes = false;
            }
        } else {
            skip_quotes = false;
        }
    }

    if skip_quotes {
        // 8. Skip quotes: If the code point in input pointed to by position is U+0027 (') or U+0022 ("), then let
        //    quote be that code point, and advance position to the next code point. Otherwise, let quote be the empty
        //    string.
        let mut quote = None;
        if is(position, b'\'') || is(position, b'"') {
            quote = unit_at(position);
            position += 1;
        }

        // 9. Set urlString to the substring of input from the code point at position to the end of the string.
        // 10. If quote is not the empty string, and there is a code point in urlString equal to quote, then truncate
        //     urlString at that code point, so that it and all subsequent code points are removed.
        let start = position;
        skip_while(&mut position, &|unit| quote != Some(unit));
        url_string = (start, position - start);
    }

    // 11. Parse: Set urlRecord to the result of encoding-parsing a URL given urlString, relative to document.
    // NB: The caller does this and the remaining steps.
    Some(DeclarativeRefresh {
        time,
        url: Some(url_string),
    })
}

/// # Safety
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_declarative_refresh(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    time: &mut u32,
    has_url: &mut bool,
    url_start: &mut usize,
    url_length: &mut usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            parse_declarative_refresh,
            parse_declarative_refresh,
        )
    };
    let Some(result) = result else {
        return false;
    };
    *time = result.time;
    *has_url = result.url.is_some();
    if let Some((start, length)) = result.url {
        *url_start = start;
        *url_length = length;
    }
    true
}

/// # Safety
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_dimension_value(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    is_percentage: &mut bool,
    value: &mut f64,
    unclamped_value: &mut f64,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            parse_dimension_value_and_unclamped_value,
            parse_dimension_value_and_unclamped_value,
        )
    };
    let Some((dimension, unclamped)) = result else {
        return false;
    };
    (*is_percentage, *value) = match dimension {
        Dimension::Length(length) => (false, length),
        Dimension::Percentage(percentage) => (true, percentage),
    };
    *unclamped_value = unclamped;
    true
}

/// Writes the color as 0xAARRGGBB.
///
/// # Safety
/// `latin1` or `utf16` must point at `length` code units of a string that stays alive for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_legacy_color_value(
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    argb: &mut u32,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let result = unsafe {
        with_view(
            latin1,
            utf16,
            length,
            |units| parse_legacy_color_value(&units.iter().map(|&unit| u16::from(unit)).collect::<CodeUnits>()),
            parse_legacy_color_value,
        )
    };
    let Some([red, green, blue, alpha]) = result else {
        return false;
    };
    *argb = u32::from_be_bytes([alpha, red, green, blue]);
    true
}
