/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::borrow::Cow;

use encoding_rs::Encoding;

use super::UrlInput;
use super::percent_encoding::{
    PercentEncodeSet, percent_decode_into, percent_encode_after_encoding_into, percent_encode_input_into,
};
use crate::textcodec::get_output_encoding;

// https://url.spec.whatwg.org/#concept-urlencoded-parser
pub fn parse(input: &[u8]) -> Vec<(String, String)> {
    parse_with(input, |text| text.into_owned())
}

/// Decode the form fields directly into the caller's string representation.
/// Fields without escapes can borrow the input, including names with no value.
pub fn parse_with<T>(input: &[u8], mut convert: impl FnMut(Cow<'_, str>) -> T) -> Vec<(T, T)> {
    // 1–3. Split on '&', skipping empty sequences. Size the final list
    // using nonempty sequences only, even for long runs of separators.
    if input.is_empty() {
        return Vec::new();
    }
    let mut output = if input.len() > 64 {
        Vec::with_capacity(count_sequences(input))
    } else {
        Vec::new()
    };
    let mut rest = input;
    while !rest.is_empty() {
        use wide::u8x64;
        let mut buffer;
        let bytes = if let Some(block) = rest.first_chunk::<64>() {
            u8x64::from_array(*block)
        } else {
            buffer = [0; 64];
            buffer[..rest.len()].copy_from_slice(rest);
            u8x64::from_array(buffer)
        };
        let amp = bytes.simd_eq(b'&').to_bitmask();
        if rest.len() > 64 && amp == 0 {
            // A sequence spanning a whole block: locate the remaining
            // separators without buffering the rest of the input.
            let end = memchr::memchr(b'&', &rest[64..]).map_or(rest.len(), |i| 64 + i);
            let pair = &rest[..end];
            let (name, value) = match memchr::memchr(b'=', pair) {
                Some(index) => (&pair[..index], &pair[index + 1..]),
                None => (pair, &[][..]),
            };
            output.push((decode(name, &mut convert), decode(value, &mut convert)));
            rest = rest.get(end + 1..).unwrap_or_default();
            continue;
        }
        // A short final block or everything up to the last separator in
        // this block. Only names and values needing decoding are copied.
        let length = if rest.len() > 64 {
            64 - amp.leading_zeros() as usize
        } else {
            rest.len()
        };
        let (input, following) = rest.split_at(length);
        rest = following;
        let eq = bytes.simd_eq(b'=').to_bitmask();
        let escapes = (bytes.simd_eq(b'%') | bytes.simd_eq(b'+')).to_bitmask();
        let active = u64::MAX >> (64 - length);
        let mut starts = ((amp << 1) | 1) & !amp & active;
        if output.capacity() == 0 {
            output.reserve_exact(starts.count_ones() as usize);
        }
        let mut field = |start: usize, end: usize| {
            if start == end {
                return convert(Cow::Borrowed(""));
            }
            let first = (escapes >> start).trailing_zeros() as usize;
            let text = &input[start..end];
            if first >= text.len() {
                return convert(utf8(text));
            }
            decode_from(text, first, &mut convert)
        };
        while starts != 0 {
            let start = starts.trailing_zeros() as usize;
            starts &= starts - 1;
            let end = (start + (amp >> start).trailing_zeros() as usize).min(input.len());
            let split = (start + (eq >> start).trailing_zeros() as usize).min(end);
            output.push((field(start, split), field((split + 1).min(end), end)));
        }
    }
    output
}

fn count_sequences(input: &[u8]) -> usize {
    use wide::u8x64;
    let (blocks, last) = input.as_chunks::<64>();
    let mut count = 0usize;
    let mut first = 1;
    for block in blocks {
        let mask = u8x64::from_array(*block).simd_eq(b'&').to_bitmask();
        count += (((mask << 1) | first) & !mask).count_ones() as usize;
        first = mask >> 63;
    }
    if !last.is_empty() {
        let skip = 64 - last.len();
        let mask = u8x64::from_array(*input.last_chunk().unwrap())
            .simd_eq(b'&')
            .to_bitmask()
            >> skip;
        count += (((mask << 1) | first) & !mask & (u64::MAX >> skip)).count_ones() as usize;
    }
    count
}

#[inline]
fn utf8(input: &[u8]) -> Cow<'_, str> {
    match str::from_utf8(input) {
        Ok(value) => Cow::Borrowed(value),
        Err(_) => String::from_utf8_lossy(input),
    }
}

// 3.4–3.5. Replace pluses with spaces and percent-decode in one pass.
// Then UTF-8 decode without BOM, replacing malformed sequences.
#[inline]
fn decode<T>(input: &[u8], convert: &mut impl FnMut(Cow<'_, str>) -> T) -> T {
    let Some(first) = memchr::memchr2(b'+', b'%', input) else {
        return convert(utf8(input));
    };
    decode_from(input, first, convert)
}

fn decode_from<T>(input: &[u8], first: usize, convert: &mut impl FnMut(Cow<'_, str>) -> T) -> T {
    // Decoding never produces more bytes than it consumes.
    if input.len() <= 128 {
        let mut buffer = [0; 128];
        buffer[..first].copy_from_slice(&input[..first]);
        let written = percent_decode_into::<true>(&input[first..], &mut buffer[first..]);
        return convert(utf8(&buffer[..first + written]));
    }
    let mut bytes = vec![0; input.len()];
    bytes[..first].copy_from_slice(&input[..first]);
    let written = percent_decode_into::<true>(&input[first..], &mut bytes[first..]);
    bytes.truncate(first + written);
    convert(Cow::Owned(
        String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    ))
}

/// Encodes one name or value in UTF-8, leaving the rest of an existing query to the caller.
pub fn encode_component<'a>(input: impl Into<UrlInput<'a>>) -> String {
    let mut output = String::new();
    percent_encode_input_into(
        input.into(),
        PercentEncodeSet::ApplicationXWWWFormUrlencoded,
        true,
        &mut output,
    );
    output
}

// https://url.spec.whatwg.org/#concept-urlencoded-serializer
// The application/x-www-form-urlencoded serializer takes a list of name-value tuples tuples, with an optional encoding encoding (default UTF-8), and then runs these steps. They return an ASCII string.
pub fn serialize<'a>(
    tuples: impl IntoIterator<Item = (UrlInput<'a>, UrlInput<'a>)>,
    encoding: &'static Encoding,
) -> String {
    // 1. Set encoding to the result of getting an output encoding from encoding.
    let encoding = get_output_encoding(encoding);

    // 2. Let output be the empty string.
    let mut output = String::new();

    // 3. For each tuple of tuples:
    for (name, value) in tuples {
        // 1. Assert: tuple's name and tuple's value are scalar value strings.

        // 2. Let name be the result of running percent-encode after encoding with encoding, tuple's name, and the application/x-www-form-urlencoded percent-encode set.
        let mut encoded_name = String::new();
        percent_encode_after_encoding_into(
            encoding,
            name,
            PercentEncodeSet::ApplicationXWWWFormUrlencoded,
            true,
            &mut encoded_name,
        );

        // 3. Let value be the result of running percent-encode after encoding with encoding, tuple's value, and the application/x-www-form-urlencoded percent-encode set.
        let mut encoded_value = String::new();
        percent_encode_after_encoding_into(
            encoding,
            value,
            PercentEncodeSet::ApplicationXWWWFormUrlencoded,
            true,
            &mut encoded_value,
        );

        // 4. If output is not the empty string, then append U+0026 (&) to output.
        if !output.is_empty() {
            output.push('&');
        }

        // 5. Append name, followed by U+003D (=), followed by value, to output.
        output.push_str(&encoded_name);
        output.push('=');
        output.push_str(&encoded_value);
    }

    // 4. Return output.
    output
}
