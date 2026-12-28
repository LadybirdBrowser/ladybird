/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use encoding_rs::Encoding;
use encoding_rs::UTF_8;

use crate::textcodec::EncodeItem;
use crate::textcodec::encode_into as textcodec_encode_into;

#[allow(dead_code)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PercentEncodeSet {
    C0Control,
    Fragment,
    Query,
    SpecialQuery,
    Path,
    Userinfo,
    Component,
    ApplicationXWWWFormUrlencoded,
}

fn code_point_is_in_percent_encode_set(code_point: char, set: PercentEncodeSet) -> bool {
    let code_point_u32 = code_point as u32;
    match set {
        // https://url.spec.whatwg.org/#c0-control-percent-encode-set
        // The C0 control percent-encode set are the C0 controls and all code points greater than U+007E (~).
        PercentEncodeSet::C0Control => !(0x20..=0x7e).contains(&code_point_u32),
        // https://url.spec.whatwg.org/#fragment-percent-encode-set
        // The query percent-encode set is the C0 control percent-encode set and U+0020 SPACE, U+0022 ("), U+0023 (#), U+003C (<), and U+003E (>).
        PercentEncodeSet::Fragment => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::C0Control)
                || [' ', '"', '<', '>', '`'].contains(&code_point)
        }
        // https://url.spec.whatwg.org/#query-percent-encode-set
        // The query percent-encode set is the C0 control percent-encode set and U+0020 SPACE, U+0022 ("), U+0023 (#), U+003C (<), and U+003E (>).
        // NOTE: The query percent-encode set cannot be defined in terms of the fragment percent-encode set due to the omission of U+0060 (`).
        PercentEncodeSet::Query => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::C0Control)
                || [' ', '"', '#', '<', '>'].contains(&code_point)
        }
        // https://url.spec.whatwg.org/#special-query-percent-encode-set
        // The special-query percent-encode set is the query percent-encode set and U+0027 (').
        PercentEncodeSet::SpecialQuery => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Query) || code_point == '\''
        }
        // https://url.spec.whatwg.org/#path-percent-encode-set
        // The path percent-encode set is the query percent-encode set and U+003F (?), U+005E (^), U+0060 (`), U+007B ({), and U+007D (}).
        PercentEncodeSet::Path => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Query)
                || ['?', '^', '`', '{', '}'].contains(&code_point)
        }
        // https://url.spec.whatwg.org/#userinfo-percent-encode-set
        // The userinfo percent-encode set is the path percent-encode set and U+002F (/), U+003A (:), U+003B (;),
        // U+003D (=), U+0040 (@), U+005B ([) to U+005D (]), inclusive, and U+007C (|).
        PercentEncodeSet::Userinfo => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Path)
                || ['/', ':', ';', '=', '@', '[', '\\', ']', '|'].contains(&code_point)
        }
        // https://url.spec.whatwg.org/#component-percent-encode-set
        // The component percent-encode set is the userinfo percent-encode set and U+0024 ($) to U+0026 (&), inclusive, U+002B (+), and U+002C (,).
        // NOTE: This is used by HTML for registerProtocolHandler(), and could also be used by other standards to
        //       percent-encode data that can then be embedded in a URL’s path, query, or fragment; or in an opaque host.
        //       Using it with UTF-8 percent-encode gives identical results to JavaScript’s encodeURIComponent() [sic]. [HTML] [ECMA-262]
        PercentEncodeSet::Component => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Userinfo)
                || ['$', '%', '&', '+', ','].contains(&code_point)
        }
        // https://url.spec.whatwg.org/#application-x-www-form-urlencoded-percent-encode-set
        // The application/x-www-form-urlencoded percent-encode set is the component percent-encode set and U+0021 (!),
        // U+0027 (') to U+0029 RIGHT PARENTHESIS, inclusive, and U+007E (~).
        PercentEncodeSet::ApplicationXWWWFormUrlencoded => {
            code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Component)
                || ['!', '\'', '(', ')', '~'].contains(&code_point)
        }
    }
}

fn append_percent_encoded(builder: &mut String, code_point: char) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let mut utf8 = [0u8; 4];
    for byte in code_point.encode_utf8(&mut utf8).as_bytes() {
        builder.push('%');
        builder.push(HEX[(byte >> 4) as usize] as char);
        builder.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn append_percent_encoded_byte(builder: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    builder.push('%');
    builder.push(HEX[(byte >> 4) as usize] as char);
    builder.push(HEX[(byte & 0x0f) as usize] as char);
}

pub(super) fn percent_encode_input_into(
    input: super::UrlInput<'_>,
    set: PercentEncodeSet,
    space_as_plus: bool,
    output: &mut String,
) {
    for code_point in input.chars() {
        if space_as_plus && code_point == ' ' {
            output.push('+');
        } else if code_point_is_in_percent_encode_set(code_point, set) {
            append_percent_encoded(output, code_point);
        } else {
            output.push(code_point);
        }
    }
}

/// The UTF-8 percent-encoding of `input` with the component percent-encode set, where `input` is UTF-16 code units, of
/// which an unpaired surrogate encodes as U+FFFD.
/// https://url.spec.whatwg.org/#string-utf-8-percent-encode
pub fn utf8_percent_encode_utf16_with_component_set(input: &[u16]) -> String {
    let mut output = String::with_capacity(input.len());
    for code_point in char::decode_utf16(input.iter().copied()) {
        let code_point = code_point.unwrap_or(char::REPLACEMENT_CHARACTER);
        if code_point_is_in_percent_encode_set(code_point, PercentEncodeSet::Component) {
            append_percent_encoded(&mut output, code_point);
        } else {
            output.push(code_point);
        }
    }
    output
}

pub(super) fn percent_decode_input(input: super::UrlInput<'_>) -> Vec<u8> {
    if let super::UrlInput::Utf8(input) = input {
        return percent_decode_bytes(input.as_bytes());
    }
    let mut output = Vec::with_capacity(input.len());
    let mut characters = input.chars();
    while let Some(character) = characters.next() {
        if character == '%' {
            let mut lookahead = characters.clone();
            if let (Some(high), Some(low)) = (lookahead.next(), lookahead.next())
                && high.is_ascii_hexdigit()
                && low.is_ascii_hexdigit()
            {
                output.push(((high.to_digit(16).unwrap() << 4) | low.to_digit(16).unwrap()) as u8);
                characters = lookahead;
                continue;
            }
        }
        output.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
    }
    output
}

pub(super) const HEX_VALUE: [u8; 256] = {
    let mut values = [0xff; 256];
    let mut i = 0;
    while i < 10 {
        values[b'0' as usize + i] = i as u8;
        i += 1;
    }
    let mut i = 0;
    while i < 6 {
        values[b'A' as usize + i] = i as u8 + 10;
        values[b'a' as usize + i] = i as u8 + 10;
        i += 1;
    }
    values
};

#[inline]
pub(super) fn decode_hex_pair([high, low]: [u8; 2]) -> Option<u8> {
    let high = HEX_VALUE[high as usize];
    let low = HEX_VALUE[low as usize];
    (high | low != 0xff).then_some((high << 4) | low)
}

// Consider 16 possible starts of percent escapes at once. The
// extra two bytes let either of the last lanes start an escape.
// Two valid escapes cannot overlap because '%' is not a hex digit.
#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline(never)]
fn decode_blocks<const PLUS_AS_SPACE: bool>(mut input: &[u8], output: &mut [u8]) -> (usize, usize) {
    use wide::u8x16;
    #[inline]
    fn hex(input: u8x16) -> (u8x16, u8x16) {
        let digit = input - u8x16::splat(b'0');
        let letter = (input | u8x16::splat(32)) - u8x16::splat(b'a');
        let decimal = digit.simd_lt(10);
        (
            decimal | letter.simd_lt(6),
            decimal.select(digit, letter + u8x16::splat(10)),
        )
    }
    let mut written = 0;
    while let Some(block) = input.first_chunk::<18>() {
        let chunk = |i: usize| u8x16::from_array(*block[i..].first_chunk::<16>().unwrap());
        let bytes = chunk(0);
        let percents = bytes.simd_eq(b'%');
        let bytes = if PLUS_AS_SPACE {
            bytes.simd_eq(b'+').select(u8x16::splat(b' '), bytes)
        } else {
            bytes
        };
        let dst = &mut output[written..written + 16];
        if !percents.any() {
            dst.copy_from_slice(&bytes.to_array());
            written += 16;
            input = &input[16..];
            continue;
        }
        let (valid_high, high) = hex(chunk(1));
        let (valid_low, low) = hex(chunk(2));
        let decode = percents & valid_high & valid_low;
        let result = decode.select((high << 4u32) | low, bytes);
        let mask = decode.to_bitmask();
        let remove = (mask << 1) | (mask << 2);
        written += super::scan::compact_block(result, remove & 0xffff, dst);
        input = &input[16 + (remove >> 16).count_ones() as usize..];
    }
    (input.len(), written)
}

// https://url.spec.whatwg.org/#percent-decode
#[inline]
pub(super) fn percent_decode_into<const PLUS_AS_SPACE: bool>(mut input: &[u8], output: &mut [u8]) -> usize {
    let mut written = 0;
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    if input.len() >= 32 {
        let (remaining, n) = decode_blocks::<PLUS_AS_SPACE>(input, output);
        input = &input[input.len() - remaining..];
        written = n;
    }

    while let Some((&byte, rest)) = input.split_first() {
        // Decode a percent sign followed by two ASCII hex digits. Leave
        // incomplete and non-hexadecimal escapes intact.
        if byte == b'%'
            && let Some((pair, tail)) = rest.split_first_chunk::<2>()
            && let Some(decoded) = decode_hex_pair(*pair)
        {
            output[written] = decoded;
            written += 1;
            input = tail;
            continue;
        }
        // Form data turns literal plus signs into spaces before percent
        // decoding. A plus sign produced by decoding %2B stays a plus.
        if PLUS_AS_SPACE && byte == b'+' {
            output[written] = b' ';
        } else if !cfg!(any(target_feature = "ssse3", target_feature = "neon"))
            && byte != b'%'
            && input.len() >= 32
            && rest[0] != b'%'
            && (!PLUS_AS_SPACE || rest[0] != b'+')
        {
            let delimiter = if PLUS_AS_SPACE {
                memchr::memchr2(b'%', b'+', rest)
            } else {
                memchr::memchr(b'%', rest)
            };
            let end = delimiter.map_or(input.len(), |i| i + 1);
            output[written..written + end].copy_from_slice(&input[..end]);
            written += end;
            input = &input[end..];
            continue;
        } else {
            output[written] = byte;
        }
        written += 1;
        input = rest;
    }
    written
}

pub fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    let Some(first) = memchr::memchr(b'%', input) else {
        return input.to_vec();
    };
    let mut output = vec![0; input.len()];
    output[..first].copy_from_slice(&input[..first]);
    let length = percent_decode_into::<false>(&input[first..], &mut output[first..]);
    output.truncate(first + length);
    output
}

// https://url.spec.whatwg.org/#string-percent-encode-after-encoding
pub(super) fn percent_encode_after_encoding_into(
    encoding: &'static Encoding,
    input: super::UrlInput<'_>,
    set: PercentEncodeSet,
    space_as_plus: bool,
    output: &mut String,
) {
    // 1. Let encoder be the result of getting an encoder from encoding.
    // 2. Let inputQueue be input converted to an I/O queue.
    // 3. Let output be the empty string.

    let is_appended_unchanged =
        |byte: u8| !(space_as_plus && byte == b' ') && !code_point_is_in_percent_encode_set(char::from(byte), set);
    let append_byte = |output: &mut String, byte: u8| {
        // 1. If spaceAsPlus is true and byte is 0x20 (SP), then append U+002B (+) to output and continue.
        if space_as_plus && byte == b' ' {
            output.push('+');
            return;
        }

        // 2. Let isomorph be a code point whose value is byte’s value.
        let code_point = char::from(byte);

        // 4. If isomorphic is not in percentEncodeSet, then append isomorph to output.
        if !code_point_is_in_percent_encode_set(code_point, set) {
            output.push(code_point);
        } else {
            append_percent_encoded_byte(output, byte);
        }
    };

    // OPTIMIZATION: The UTF-8 encoder turns each code point into its UTF-8 bytes and never reports an error, so skip
    //               encoding_rs and copy the run of ASCII bytes that are appended unchanged in bulk.
    if encoding == UTF_8 {
        let mut remaining = input;
        while let Some(code_point) = remaining.first_code_point() {
            let unchanged_length = remaining.ascii_prefix_length(is_appended_unchanged);
            if unchanged_length > 0 {
                remaining.slice(0..unchanged_length).append_ascii_to(output);
                remaining = remaining.suffix(unchanged_length);
                continue;
            }
            for &byte in code_point.encode_utf8(&mut [0; 4]).as_bytes() {
                append_byte(output, byte);
            }
            remaining = remaining.suffix(remaining.char_length(code_point));
        }

        // 6. Return output.
        return;
    }

    let on_item = |item| match item {
        EncodeItem::Byte(byte) => append_byte(output, byte),
        EncodeItem::Error(error) => {
            output.push_str("%26%23");
            output.push_str(&error.to_string());
            output.push_str("%3B");
        }
    };
    let did_succeed = match input {
        super::UrlInput::Utf8(input) => textcodec_encode_into(encoding, input, on_item),
        super::UrlInput::Latin1(input) => crate::textcodec::encode_utf16_into(
            encoding,
            &input.iter().map(|&byte| u16::from(byte)).collect::<Vec<_>>(),
            on_item,
        ),
        super::UrlInput::Utf16(input) => crate::textcodec::encode_utf16_into(encoding, input, on_item),
    };
    assert!(did_succeed, "encoding_rs should encode into any output encoding");

    // 6. Return output.
}

pub(super) fn append_percent_encoded_if_necessary(buffer: &mut String, code_point: char, set: PercentEncodeSet) {
    if code_point_is_in_percent_encode_set(code_point, set) {
        append_percent_encoded(buffer, code_point);
    } else {
        buffer.push(code_point);
    }
}
