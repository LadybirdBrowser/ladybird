/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::character_types::is_ascii_whitespace;
use ak::{GenericLexer, Utf16StringUnits};

/// https://infra.spec.whatwg.org/#normalize-newlines
pub fn normalize_newlines(input: &[u16]) -> ak::Utf16String {
    const CR: u16 = b'\r' as u16;
    const LF: u16 = b'\n' as u16;
    if !input.contains(&CR) {
        return ak::Utf16String::from_utf16(input);
    }
    // To normalize newlines in a string, replace every U+000D CR U+000A LF code point pair with a single U+000A LF code
    // point, and then replace every remaining U+000D CR code point with a U+000A LF code point.
    let mut output = Vec::with_capacity(input.len());
    let mut units = input.iter().copied().peekable();
    while let Some(unit) = units.next() {
        if unit == CR {
            if units.peek() == Some(&LF) {
                units.next();
            }
            output.push(LF);
        } else {
            output.push(unit);
        }
    }
    ak::Utf16String::from_utf16(&output)
}

/// https://infra.spec.whatwg.org/#strip-leading-and-trailing-ascii-whitespace
pub fn strip_leading_and_trailing_ascii_whitespace<T: Copy + Into<u32>>(code_units: &[T]) -> &[T] {
    let start = code_units
        .iter()
        .position(|&code_unit| !is_ascii_whitespace(code_unit))
        .unwrap_or(code_units.len());
    let end = code_units
        .iter()
        .rposition(|&code_unit| !is_ascii_whitespace(code_unit))
        .map_or(start, |end| end + 1);
    &code_units[start..end]
}

/// https://infra.spec.whatwg.org/#strip-and-collapse-ascii-whitespace
pub fn strip_and_collapse_ascii_whitespace<T: Copy + Into<u32> + From<u8>>(code_units: &[T]) -> Vec<T> {
    // Replace any sequence of one or more consecutive code points that are ASCII whitespace in the string with a single
    // U+0020 SPACE code point, and then remove any leading and trailing ASCII whitespace from that string.
    let mut result = Vec::with_capacity(code_units.len());
    let mut pending_space = false;
    for &code_unit in code_units {
        if is_ascii_whitespace(code_unit) {
            pending_space = !result.is_empty();
            continue;
        }
        if pending_space {
            result.push(T::from(b' '));
            pending_space = false;
        }
        result.push(code_unit);
    }
    result
}

/// https://infra.spec.whatwg.org/#split-on-ascii-whitespace
pub fn split_on_ascii_whitespace(units: Utf16StringUnits<'_>) -> impl Iterator<Item = Utf16StringUnits<'_>> {
    let (one_byte, is_ascii, two_byte): (&[u8], bool, &[u16]) = match units {
        Utf16StringUnits::Ascii(units) => (units, true, &[]),
        Utf16StringUnits::Latin1(units) => (units, false, &[]),
        Utf16StringUnits::Utf16(units) => (&[], false, units),
    };
    let one_byte_tokens = one_byte
        .split(|&unit| is_ascii_whitespace(unit))
        .filter(|token| !token.is_empty())
        .map(move |token| {
            // NB: A token of a string with non-ASCII code units may hold none of them, and ASCII code units are never
            //     Latin-1 units.
            if is_ascii || token.is_ascii() {
                Utf16StringUnits::Ascii(token)
            } else {
                Utf16StringUnits::Latin1(token)
            }
        });
    let two_byte_tokens = two_byte
        .split(|&unit| is_ascii_whitespace(unit))
        .filter(|token| !token.is_empty())
        .map(Utf16StringUnits::Utf16);
    one_byte_tokens.chain(two_byte_tokens)
}

/// https://infra.spec.whatwg.org/#split-on-commas
pub fn split_on_commas(input: &[u16]) -> impl Iterator<Item = &[u16]> {
    const COMMA: u16 = b',' as u16;

    // 1. Let position be a position variable for input, initially pointing at the start of input.
    let mut lexer = GenericLexer::new(input);

    // 2. Let tokens be a list of strings, initially empty.
    // NB: Yield borrowed slices lazily to avoid allocating the list.
    let next_token = move || {
        // 3. While position is not past the end of input:
        if lexer.is_eof() {
            return None;
        }

        // 3.1. Let token be the result of collecting a sequence of code points that are not U+002C (,) from input,
        //      given position.
        let token = lexer.consume_while(|unit| unit != COMMA);

        // 3.2. Strip leading and trailing ASCII whitespace from token.
        let token = strip_leading_and_trailing_ascii_whitespace(token);

        // 3.3. Append token to tokens.
        // NB: Yield the token after advancing the lexer in step 3.4.

        // 3.4. If position is not past the end of input:
        if !lexer.is_eof() {
            // 3.4.1. Assert: the code point at position within input is U+002C (,).
            // 3.4.2. Advance position by 1.
            assert!(lexer.consume_specific(COMMA));
        }

        Some(token)
    };

    // 4. Return tokens.
    core::iter::from_fn(next_token)
}
