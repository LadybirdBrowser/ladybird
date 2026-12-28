/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::UrlInput;
use encoding_rs::Encoding;
use encoding_rs::UTF_8;
use std::borrow::Cow;

use crate::textcodec::EncodeItem;
use crate::textcodec::encode_into as textcodec_encode_into;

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

impl PercentEncodeSet {
    const fn contains(self, byte: u8) -> bool {
        use PercentEncodeSet::*;
        match self {
            // https://url.spec.whatwg.org/#c0-control-percent-encode-set
            C0Control => byte < 0x20 || byte > 0x7e,
            // https://url.spec.whatwg.org/#fragment-percent-encode-set
            Fragment => C0Control.contains(byte) || matches!(byte, b' ' | b'"' | b'<' | b'>' | b'`'),
            // https://url.spec.whatwg.org/#query-percent-encode-set
            Query => C0Control.contains(byte) || matches!(byte, b' ' | b'"' | b'#' | b'<' | b'>'),
            // https://url.spec.whatwg.org/#special-query-percent-encode-set
            SpecialQuery => Query.contains(byte) || byte == b'\'',
            // https://url.spec.whatwg.org/#path-percent-encode-set
            Path => Query.contains(byte) || matches!(byte, b'?' | b'^' | b'`' | b'{' | b'}'),
            // https://url.spec.whatwg.org/#userinfo-percent-encode-set
            Userinfo => Path.contains(byte) || matches!(byte, b'/' | b':' | b';' | b'=' | b'@' | b'['..=b']' | b'|'),
            // https://url.spec.whatwg.org/#component-percent-encode-set
            Component => Userinfo.contains(byte) || matches!(byte, b'$'..=b'&' | b'+' | b','),
            // https://url.spec.whatwg.org/#application-x-www-form-urlencoded-percent-encode-set
            ApplicationXWWWFormUrlencoded => Component.contains(byte) || matches!(byte, b'!' | b'\''..=b')' | b'~'),
        }
    }

    pub(super) const fn table(self) -> [bool; 256] {
        let mut table = [false; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = self.contains(i as u8);
            i += 1;
        }
        table
    }

    #[inline]
    pub(super) fn delimiters(self) -> &'static super::scan::Delimiters {
        use super::scan::Delimiters;
        use PercentEncodeSet::*;
        match self {
            Path => &const { Delimiters::new(Path.table()) },
            Query => &const { Delimiters::new(Query.table()) },
            SpecialQuery => &super::scan::QUERY,
            Fragment => &super::scan::FRAGMENT,
            C0Control => &const { Delimiters::new(C0Control.table()) },
            Userinfo => &super::scan::USERINFO,
            Component => &const { Delimiters::new(Component.table()) },
            ApplicationXWWWFormUrlencoded => &const { Delimiters::new(ApplicationXWWWFormUrlencoded.table()) },
        }
    }

    pub(super) const fn short_table(self) -> [[u8; 4]; 256] {
        let mut table = [[0; 4]; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = if self.contains(i as u8) {
                [ESCAPES[3 * i], ESCAPES[3 * i + 1], ESCAPES[3 * i + 2], 3]
            } else {
                [i as u8, 0, 0, 1]
            };
            i += 1;
        }
        table
    }

    #[inline]
    fn lookup(self) -> &'static [bool; 256] {
        use PercentEncodeSet::*;
        static TABLES: [[bool; 256]; 8] = [
            C0Control.table(),
            Fragment.table(),
            Query.table(),
            SpecialQuery.table(),
            Path.table(),
            Userinfo.table(),
            Component.table(),
            ApplicationXWWWFormUrlencoded.table(),
        ];
        &TABLES[self as usize]
    }
}

pub(super) const ESCAPES: &[u8; 3 * 256] = &{
    let hex = b"0123456789ABCDEF";
    let mut escapes = [b'%'; 3 * 256];
    let mut i = 0;
    while i < 256 {
        escapes[i * 3 + 1] = hex[i >> 4];
        escapes[i * 3 + 2] = hex[i & 15];
        i += 1;
    }
    escapes
};

#[inline]
pub(super) fn append_percent_encoded_byte(output: &mut String, byte: u8) {
    // All percent-encode sets include non-ASCII bytes. Each UTF-8 byte is escaped individually.
    const TEXT: &str = match str::from_utf8(ESCAPES) {
        Ok(text) => text,
        Err(_) => panic!("percent escapes are ASCII"),
    };
    let index = 3 * usize::from(byte);
    output.push_str(&TEXT[index..index + 3]);
}

// Starting at a byte that must be escaped, emit it and every following
// non-ASCII byte. All percent-encode sets include those bytes.
#[inline(always)]
pub(super) fn append_escaped_run(output: &mut String, bytes: &[u8], mut i: usize, _set: PercentEncodeSet) -> usize {
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    if bytes.len() - i >= 32 {
        let written = append_escaped_blocks::<true>(output, &bytes[i..], _set);
        if written != 0 {
            return i + written;
        }
    }
    append_percent_encoded_byte(output, bytes[i]);
    i += 1;
    let lookup = _set.lookup();
    while let Some(&byte) = bytes.get(i)
        && lookup[byte as usize]
        && !matches!(byte, b'?' | b'#')
    {
        append_percent_encoded_byte(output, byte);
        i += 1;
    }
    i
}

#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
#[inline(never)]
fn append_escaped_blocks<const STRUCTURAL: bool>(
    output: &mut String,
    mut bytes: &[u8],
    set: PercentEncodeSet,
) -> usize {
    use wide::u8x16;
    // For each four-byte group, emit one literal byte or three escaped bytes.
    // The mask selects indices in three tables: the literal/% byte, and both
    // ASCII digits of the hex representation of each byte.
    const EXPAND: [[u8; 16]; 16] = {
        let mut table = [[0; 16]; 16];
        let mut mask = 0;
        while mask < 16 {
            let mut index = 0;
            let mut lane = 0;
            while lane < 4 {
                table[mask][index] = lane * 4;
                index += 1;
                if mask & (1 << lane) != 0 {
                    table[mask][index] = lane * 4 + 1;
                    table[mask][index + 1] = lane * 4 + 2;
                    index += 2;
                }
                lane += 1;
            }
            mask += 1;
        }
        table
    };
    let escapes = set.delimiters();
    let count = bytes.len();
    let mut buffer = [0; 272];
    let mut written = 0;
    while let Some(chunk) = bytes.first_chunk::<16>() {
        let input = u8x16::from_array(*chunk);
        let high = input.to_bitmask();
        let mut stop = 0;
        let escaped = if high == 65535 {
            u8x16::splat(255)
        } else {
            if STRUCTURAL {
                stop = match set {
                    PercentEncodeSet::Path => {
                        let next = u32::from(matches!(bytes.get(16), Some(b'.' | b'%')));
                        let dot_or_percent = (input.simd_eq(b'.') | input.simd_eq(b'%')).to_bitmask() | (next << 16);
                        let slash = input.simd_eq(b'/').to_bitmask();
                        (input.simd_eq(b'?') | input.simd_eq(b'#') | input.simd_eq(b'\\')).to_bitmask()
                            | (slash & (dot_or_percent >> 1))
                    }
                    PercentEncodeSet::C0Control => (input.simd_eq(b'?') | input.simd_eq(b'#')).to_bitmask(),
                    PercentEncodeSet::Query | PercentEncodeSet::SpecialQuery => input.simd_eq(b'#').to_bitmask(),
                    _ => 0,
                };
            }
            escapes.matches16(input)
        };
        let mask = escaped.to_bitmask();
        let hex = u8x16::from_array(*b"0123456789ABCDEF");
        if mask == 0 {
            buffer[written..written + 16].copy_from_slice(chunk);
            written += 16;
        } else {
            let x = escaped.select(u8x16::splat(b'%'), input);
            let y = hex.shuffle(input >> 4u32);
            let z = hex.shuffle(input & u8x16::splat(15));
            let a = x.interleave_low(z);
            let b = x.interleave_high(z);
            let c = y.interleave_low(y);
            let d = y.interleave_high(y);
            let words = [
                a.interleave_low(c),
                a.interleave_high(c),
                b.interleave_low(d),
                b.interleave_high(d),
            ];
            if mask == 65535 {
                let out = &mut buffer[written..written + 52];
                for (lane, bytes) in words.iter().enumerate() {
                    let start = lane * 12;
                    out[start..start + 16].copy_from_slice(&bytes.shuffle(u8x16::from_array(EXPAND[15])).to_array());
                }
                written += 48;
            } else {
                for (lane, bytes) in words.iter().enumerate() {
                    let bits = (mask >> (lane * 4)) & 15;
                    let indices = u8x16::from_array(EXPAND[bits as usize]);
                    buffer[written..written + 16].copy_from_slice(&bytes.shuffle(indices).to_array());
                    written += 4 + 2 * bits.count_ones() as usize;
                }
            }
        }
        if stop != 0 {
            // Drop bytes at and beyond the first delimiter. That delimiter
            // is ASCII, so the remaining prefix ends at a character boundary.
            let keep = stop.trailing_zeros();
            written -= (16 - keep + 2 * (mask >> keep).count_ones()) as usize;
            bytes = &bytes[keep as usize..];
            break;
        }
        bytes = &bytes[16..];
        if written >= 208 {
            output.push_str(&super::input::validated_str(&buffer[..256])[..written]);
            written = 0;
        }
    }
    if written == 0 && bytes.len() == count {
        return 0;
    }
    if written > 0 {
        output.push_str(super::input::scratch_str(&buffer, written));
    }
    while let Some((&byte, rest)) = bytes.split_first()
        && !byte.is_ascii()
    {
        append_percent_encoded_byte(output, byte);
        bytes = rest;
    }
    count - bytes.len()
}

#[inline]
fn append_percent_encoded(output: &mut String, code_point: char) {
    for &byte in code_point.encode_utf8(&mut [0; 4]).as_bytes() {
        append_percent_encoded_byte(output, byte);
    }
}

// The caller has already reserved space for the result.
#[inline(always)]
pub(super) fn percent_encode_str_into(text: &str, set: PercentEncodeSet, space_as_plus: bool, output: &mut String) {
    let table = set.lookup();
    if text.len() < 8 {
        for byte in text.bytes() {
            if space_as_plus && byte == b' ' {
                output.push('+');
            } else if byte.is_ascii() && !table[byte as usize] {
                output.push(char::from(byte));
            } else {
                append_percent_encoded_byte(output, byte);
            }
        }
        return;
    }
    #[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
    let text = if !space_as_plus && text.len() >= 32 {
        &text[append_escaped_blocks::<false>(output, text.as_bytes(), set)..]
    } else {
        text
    };
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        if !table[byte as usize] && !(space_as_plus && byte == b' ') {
            continue;
        }
        // Only slice runs of ASCII bytes. Consecutive escaped bytes can be part
        // of a single multi-byte character, so never slice between them.
        if start < index {
            output.push_str(&text[start..index]);
        }
        if space_as_plus && byte == b' ' {
            output.push('+');
        } else {
            append_percent_encoded_byte(output, byte);
        }
        start = index + 1;
    }
    if start < text.len() {
        output.push_str(&text[start..]);
    }
}

pub(super) fn percent_encode_input_into(
    input: super::UrlInput<'_>,
    set: PercentEncodeSet,
    space_as_plus: bool,
    output: &mut String,
) {
    let table = set.lookup();
    output.reserve(input.len());
    match input {
        super::UrlInput::Utf8(text) => {
            percent_encode_str_into(text, set, space_as_plus, output);
        }
        super::UrlInput::Latin1(_) | super::UrlInput::Utf16(_) => {
            for code_point in input.chars() {
                if space_as_plus && code_point == ' ' {
                    output.push('+');
                } else if !code_point.is_ascii() || table[code_point as usize] {
                    append_percent_encoded(output, code_point);
                } else {
                    output.push(code_point);
                }
            }
        }
    }
}

/// The UTF-8 percent-encoding of `input` with the component percent-encode set, where `input` is UTF-16 code units, of
/// which an unpaired surrogate encodes as U+FFFD.
/// https://url.spec.whatwg.org/#string-utf-8-percent-encode
pub fn utf8_percent_encode_utf16_with_component_set(input: &[u16]) -> String {
    let mut output = String::new();
    percent_encode_input_into(input.into(), PercentEncodeSet::Component, false, &mut output);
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

    // Every non-ASCII byte must be escaped, so UTF-8 needs no intermediate encoded buffer.
    if encoding == UTF_8 {
        return percent_encode_input_into(input, set, space_as_plus, output);
    }

    let append_byte = |output: &mut String, byte: u8| {
        // 1. If spaceAsPlus is true and byte is 0x20 (SP), then append U+002B (+) to output and continue.
        if space_as_plus && byte == b' ' {
            output.push('+');
            return;
        }

        // 2. Let isomorph be a code point whose value is byte’s value.
        let code_point = char::from(byte);

        // 4. If isomorphic is not in percentEncodeSet, then append isomorph to output.
        if !set.lookup()[byte as usize] {
            output.push(code_point);
        } else {
            append_percent_encoded_byte(output, byte);
        }
    };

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

// Encode a series of fields and separators in a stack buffer. Each byte
// writes up to three characters and a count, so a full buffer can be
// flushed with at most three bytes of unused space. Short results never
// need a heap allocation when consumed in the callback.
pub(super) struct PercentEncoder<const N: usize> {
    set: PercentEncodeSet,
    table: &'static [[u8; 4]; 256],
    bytes: [u8; N],
    written: usize,
    output: String,
}

impl<const N: usize> PercentEncoder<N> {
    #[inline]
    pub(super) fn new(set: PercentEncodeSet, table: &'static [[u8; 4]; 256]) -> Self {
        Self {
            set,
            table,
            bytes: [0; N],
            written: 0,
            output: String::new(),
        }
    }

    fn flush(&mut self) {
        self.output
            .push_str(super::input::scratch_str(&self.bytes, self.written));
        self.written = 0;
    }

    pub(super) fn finish_with<T>(mut self, convert: impl FnOnce(Cow<'_, str>) -> T) -> T {
        if self.output.is_empty() {
            return convert(Cow::Borrowed(super::input::scratch_str(&self.bytes, self.written)));
        }
        self.flush();
        convert(Cow::Owned(self.output))
    }

    pub(super) fn finish(self) -> String {
        self.finish_with(|s| s.into_owned())
    }

    #[inline(always)]
    pub(super) fn separator(&mut self, byte: u8) {
        if self.written > N - 4 {
            self.flush();
        }
        self.bytes[self.written] = byte;
        self.written += 1;
    }

    #[inline(always)]
    fn byte(&mut self, byte: u8) {
        if self.written > N - 4 {
            self.flush();
        }
        let entry = &self.table[usize::from(byte)];
        self.bytes[self.written..self.written + 4].copy_from_slice(entry);
        self.written += usize::from(entry[3]);
    }

    #[inline]
    pub(super) fn field(&mut self, input: UrlInput<'_>) {
        match input {
            UrlInput::Utf8(text) => self.utf8(text.as_bytes()),
            UrlInput::Latin1(bytes) => self.latin1(bytes),
            UrlInput::Utf16(units) => self.utf16(units),
        }
    }

    pub(super) fn latin1(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte.is_ascii() {
                self.byte(byte);
            } else {
                self.byte(0xc0 | (byte >> 6));
                self.byte(0x80 | (byte & 63));
            }
        }
    }
    pub(super) fn utf16(&mut self, units: &[u16]) {
        for c in char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                self.byte(byte);
            }
        }
    }

    #[inline(always)]
    pub(super) fn utf8(&mut self, bytes: &[u8]) {
        if bytes.len() <= (N - 1 - self.written) / 3 {
            if bytes.len() >= 16 && self.set.delimiters().find(bytes) == bytes.len() {
                self.bytes[self.written..self.written + bytes.len()].copy_from_slice(bytes);
                self.written += bytes.len();
                return;
            }
            let mut written = self.written;
            for &byte in bytes {
                let entry = &self.table[usize::from(byte)];
                self.bytes[written..written + 4].copy_from_slice(entry);
                written += usize::from(entry[3]);
            }
            self.written = written;
            return;
        }
        for &byte in bytes {
            self.byte(byte);
        }
    }
}
