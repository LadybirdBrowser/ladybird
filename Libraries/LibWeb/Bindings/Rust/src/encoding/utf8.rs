/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! UTF-8 decoding and encoding, https://encoding.spec.whatwg.org/#utf-8

use std::borrow::Cow;

use ak::Utf16StringUnits;
use encoding_rs::UTF_8;

/// UTF-8 decode for a string returned to script. Check the length before allocating the UTF-16 string, which has
/// a limit of its own. This can run while the bytes of an ArrayBuffer are borrowed, so it allocates no JS cells.
#[cfg(not(test))]
pub(crate) fn decode_for_js(bytes: &[u8]) -> crate::bindings::WebIdlResult<ak::Utf16String> {
    let text = decode_with_length_limit(bytes, libjs_rust::api::max_js_string_length())
        .ok_or_else(|| crate::bindings::Exception::range_error("Invalid string length"))?;
    Ok(ak::Utf16String::from_utf8(&text))
}

fn decode_with_length_limit(bytes: &[u8], limit: usize) -> Option<Cow<'_, str>> {
    let (text, _) = UTF_8.decode_with_bom_removal(bytes);
    // OPTIMIZATION: Each UTF-16 code unit takes at least one UTF-8 byte. Only count code units if the bytes
    //               alone do not tell us whether the text fits.
    if text.len() > limit && (text.is_ascii() || text.encode_utf16().nth(limit).is_some()) {
        return None;
    }
    Some(text)
}

/// The scalar values of a string with UTF-16 storage, each with the number of code units it takes. A lone surrogate
/// reads as U+FFFD, which takes as many code units.
fn scalar_values(code_units: &[u16]) -> impl Iterator<Item = (char, usize)> + '_ {
    char::decode_utf16(code_units.iter().copied()).map(|scalar_value| match scalar_value {
        Ok(scalar_value) => (scalar_value, scalar_value.len_utf16()),
        Err(_) => (char::REPLACEMENT_CHARACTER, 1),
    })
}

/// The number of code units read and of bytes written by the encodeInto() algorithm,
/// https://encoding.spec.whatwg.org/#dom-textencoder-encodeinto
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EncodeIntoProgress {
    pub(crate) read: usize,
    pub(crate) written: usize,
}

/// Encodes the scalar values of the string that fit in `capacity` bytes, in order, and stops at the first one that
/// does not. `write` stores bytes at the offset it is given.
pub(crate) fn encode_into(
    units: &Utf16StringUnits<'_>,
    capacity: usize,
    mut write: impl FnMut(usize, &[u8]),
) -> EncodeIntoProgress {
    match units {
        Utf16StringUnits::Ascii(bytes) => {
            // Every scalar value of ASCII storage is one code unit and one byte.
            let length = bytes.len().min(capacity);
            write(0, &bytes[..length]);
            EncodeIntoProgress {
                read: length,
                written: length,
            }
        }
        Utf16StringUnits::Latin1(latin1) => {
            let mut progress = EncodeIntoProgress { read: 0, written: 0 };
            let mut bytes = [0; 2];
            for &byte in *latin1 {
                let encoded = char::from(byte).encode_utf8(&mut bytes);
                if capacity - progress.written < encoded.len() {
                    break;
                }
                write(progress.written, encoded.as_bytes());
                progress.read += 1;
                progress.written += encoded.len();
            }
            progress
        }
        Utf16StringUnits::Utf16(code_units) => {
            let mut progress = EncodeIntoProgress { read: 0, written: 0 };
            let mut bytes = [0; 4];
            for (scalar_value, code_unit_count) in scalar_values(code_units) {
                let encoded = scalar_value.encode_utf8(&mut bytes);
                if capacity - progress.written < encoded.len() {
                    break;
                }
                write(progress.written, encoded.as_bytes());
                progress.read += code_unit_count;
                progress.written += encoded.len();
            }
            progress
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_length_counts_utf16_code_units_after_bom_removal_and_replacement() {
        assert_eq!(decode_with_length_limit(b"abc", 2), None);
        assert_eq!(decode_with_length_limit(b"abc", 3).as_deref(), Some("abc"));
        assert_eq!(
            decode_with_length_limit("\u{feff}é🦬".as_bytes(), 3).as_deref(),
            Some("é🦬")
        );
        assert_eq!(decode_with_length_limit("é🦬".as_bytes(), 2), None);
        assert_eq!(decode_with_length_limit(b"\xff", 1).as_deref(), Some("\u{fffd}"));
        assert_eq!(decode_with_length_limit(b"\xff\xff", 1), None);
    }

    fn utf16(string: &str) -> Vec<u16> {
        string.encode_utf16().collect()
    }

    fn encoded_into(units: &Utf16StringUnits<'_>, capacity: usize) -> (EncodeIntoProgress, Vec<u8>) {
        let mut output = vec![0; capacity];
        let progress = encode_into(units, capacity, |offset, bytes| {
            output[offset..offset + bytes.len()].copy_from_slice(bytes);
        });
        (progress, output)
    }

    #[test]
    fn encode_into_encodes_lone_surrogates_as_replacement_characters() {
        let string = [0x61, 0xD800, 0x62, 0xDC00];
        let (progress, output) = encoded_into(&Utf16StringUnits::Utf16(&string), 8);
        assert_eq!(progress, EncodeIntoProgress { read: 4, written: 8 });
        assert_eq!(output, [0x61, 0xEF, 0xBF, 0xBD, 0x62, 0xEF, 0xBF, 0xBD]);
    }

    #[test]
    fn encode_into_stops_before_a_scalar_value_that_does_not_fit() {
        let string = utf16("ab\u{1F600}c");
        let (progress, output) = encoded_into(&Utf16StringUnits::Utf16(&string), 5);
        assert_eq!(progress, EncodeIntoProgress { read: 2, written: 2 });
        assert_eq!(output, [0x61, 0x62, 0, 0, 0]);

        let (progress, output) = encoded_into(&Utf16StringUnits::Utf16(&string), 6);
        assert_eq!(progress, EncodeIntoProgress { read: 4, written: 6 });
        assert_eq!(output, [0x61, 0x62, 0xF0, 0x9F, 0x98, 0x80]);
    }

    #[test]
    fn encode_into_counts_code_units_read() {
        let string = utf16("\u{E9}\u{1F600}");
        let (progress, _) = encoded_into(&Utf16StringUnits::Utf16(&string), 16);
        assert_eq!(progress, EncodeIntoProgress { read: 3, written: 6 });

        let (progress, output) = encoded_into(&Utf16StringUnits::Ascii(b"xyz"), 2);
        assert_eq!(progress, EncodeIntoProgress { read: 2, written: 2 });
        assert_eq!(output, b"xy");
    }
}
