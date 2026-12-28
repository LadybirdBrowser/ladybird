/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// Borrowed URL input. Offsets refer to storage units, not Unicode scalar values.
#[derive(Clone, Copy)]
pub enum UrlInput<'a> {
    Utf8(&'a str),
    /// One byte per code unit, each of them the code point of that value.
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

#[derive(Clone)]
enum CharIndices<'a> {
    Utf8(std::str::CharIndices<'a>),
    Latin1(std::iter::Enumerate<std::slice::Iter<'a, u8>>),
    Utf16 {
        characters: std::char::DecodeUtf16<std::iter::Copied<std::slice::Iter<'a, u16>>>,
        offset: usize,
    },
}

impl Iterator for CharIndices<'_> {
    type Item = (usize, char);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Utf8(characters) => characters.next(),
            Self::Latin1(characters) => characters.next().map(|(offset, &byte)| (offset, char::from(byte))),
            Self::Utf16 { characters, offset } => {
                let character = characters.next()?.unwrap_or(char::REPLACEMENT_CHARACTER);
                let start = *offset;
                *offset += character.len_utf16();
                Some((start, character))
            }
        }
    }
}

impl<'a> UrlInput<'a> {
    pub(crate) fn len(self) -> usize {
        match self {
            Self::Utf8(text) => text.len(),
            Self::Latin1(text) => text.len(),
            Self::Utf16(text) => text.len(),
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Drop one leading ASCII delimiter without copying or transcoding.
    pub fn without_leading_ascii(self, delimiter: u8) -> Self {
        if delimiter.is_ascii() && self.first_code_point() == Some(char::from(delimiter)) {
            self.suffix(1)
        } else {
            self
        }
    }

    #[inline]
    pub(crate) fn slice(self, range: std::ops::Range<usize>) -> Self {
        match self {
            Self::Utf8(text) => Self::Utf8(&text[range]),
            Self::Latin1(text) => Self::Latin1(&text[range]),
            Self::Utf16(text) => Self::Utf16(&text[range]),
        }
    }

    #[inline]
    pub(crate) fn suffix(self, offset: usize) -> Self {
        self.slice(offset..self.len())
    }

    #[inline]
    pub(crate) fn first_code_point(self) -> Option<char> {
        match self {
            Self::Utf8(text) => match text.as_bytes().first() {
                Some(&byte) if byte.is_ascii() => Some(char::from(byte)),
                _ => text.chars().next(),
            },
            Self::Latin1(text) => text.first().map(|&byte| char::from(byte)),
            Self::Utf16(text) => match text.first() {
                Some(&unit) if unit <= 0x7f => Some(char::from(unit as u8)),
                _ => self.chars().next(),
            },
        }
    }

    pub(crate) fn chars(self) -> impl Iterator<Item = char> + Clone + 'a {
        self.char_indices().map(|(_, character)| character)
    }

    pub(crate) fn char_indices(self) -> impl Iterator<Item = (usize, char)> + Clone + 'a {
        match self {
            Self::Utf8(text) => CharIndices::Utf8(text.char_indices()),
            Self::Latin1(text) => CharIndices::Latin1(text.iter().enumerate()),
            Self::Utf16(text) => CharIndices::Utf16 {
                characters: char::decode_utf16(text.iter().copied()),
                offset: 0,
            },
        }
    }

    #[inline]
    pub(crate) fn starts_with(self, prefix: &str) -> bool {
        match self {
            Self::Utf8(text) => text.starts_with(prefix),
            Self::Latin1(text) => {
                let mut bytes = text.iter();
                prefix
                    .chars()
                    .all(|character| bytes.next().map(|&byte| char::from(byte)) == Some(character))
            }
            Self::Utf16(text) if prefix.is_ascii() => {
                let mut units = text.iter();
                prefix.bytes().all(|byte| units.next() == Some(&u16::from(byte)))
            }
            Self::Utf16(_) => {
                let mut characters = self.chars();
                prefix.chars().all(|character| characters.next() == Some(character))
            }
        }
    }

    #[inline]
    pub(crate) fn find(self, character: char) -> Option<usize> {
        match self {
            Self::Utf8(text) if character.is_ascii() => memchr::memchr(character as u8, text.as_bytes()),
            Self::Utf8(text) => text.find(character),
            Self::Latin1(text) => {
                let byte = u8::try_from(u32::from(character)).ok()?;
                memchr::memchr(byte, text)
            }
            Self::Utf16(text) if character.is_ascii() => text.iter().position(|unit| *unit == character as u16),
            Self::Utf16(_) => self
                .char_indices()
                .find_map(|(offset, candidate)| (candidate == character).then_some(offset)),
        }
    }

    pub(crate) fn contains_tab_or_newline(self) -> bool {
        match self {
            Self::Utf8(input) => super::scan::TAB_OR_NEWLINE.find(input.as_bytes()) != input.len(),
            Self::Latin1(input) => super::scan::TAB_OR_NEWLINE.find(input) != input.len(),
            Self::Utf16(input) => input.iter().any(|unit| matches!(unit, 9 | 10 | 13)),
        }
    }

    #[inline]
    pub(crate) fn find_ascii(self, mut predicate: impl FnMut(u8) -> bool) -> Option<usize> {
        match self {
            Self::Utf8(text) => text.bytes().position(|byte| byte.is_ascii() && predicate(byte)),
            Self::Latin1(text) => text.iter().position(|byte| byte.is_ascii() && predicate(*byte)),
            Self::Utf16(text) => text.iter().position(|unit| *unit <= 0x7f && predicate(*unit as u8)),
        }
    }

    #[inline]
    pub(crate) fn ascii_prefix_length(self, predicate: impl Fn(u8) -> bool) -> usize {
        match self {
            Self::Utf8(text) => text
                .as_bytes()
                .iter()
                .position(|byte| !byte.is_ascii() || !predicate(*byte))
                .unwrap_or(text.len()),
            Self::Latin1(text) => text
                .iter()
                .position(|byte| !byte.is_ascii() || !predicate(*byte))
                .unwrap_or(text.len()),
            Self::Utf16(text) => text
                .iter()
                .position(|unit| *unit > 0x7f || !predicate(*unit as u8))
                .unwrap_or(text.len()),
        }
    }

    #[inline]
    pub(crate) fn append_ascii_to(self, output: &mut String) {
        match self {
            Self::Utf8(text) => {
                debug_assert!(text.is_ascii());
                output.push_str(text);
            }
            Self::Latin1(bytes) => {
                debug_assert!(bytes.is_ascii());
                output.push_str(validated_str(bytes));
            }
            Self::Utf16(units) => {
                output.reserve(units.len());
                for &unit in units {
                    assert!(unit <= 0x7f);
                    output.push(char::from(unit as u8));
                }
            }
        }
    }

    pub(crate) fn append_ascii_lowercase_to(self, output: &mut String) {
        let start = output.len();
        self.append_ascii_to(output);
        output[start..].make_ascii_lowercase();
    }

    #[inline]
    pub(super) fn convert_to_utf8(self, buffer: &mut str) -> (usize, usize) {
        match self {
            Self::Latin1(input) => encoding_rs::mem::convert_latin1_to_str_partial(input, buffer),
            Self::Utf16(input) => encoding_rs::mem::convert_utf16_to_str_partial(input, buffer),
            Self::Utf8(_) => unreachable!(),
        }
    }

    pub(super) fn utf8_space(self) -> Option<usize> {
        // Count the extra bytes needed before allocating. A valid surrogate
        // pair uses four bytes, so counting three bytes per surrogate is
        // also sufficient for isolated surrogates, which become U+FFFD.
        let extra = match self {
            Self::Latin1(input) => {
                let (blocks, tail) = input.as_chunks::<64>();
                let high: usize = blocks
                    .iter()
                    .map(|block| wide::u8x64::from_array(*block).to_bitmask().count_ones() as usize)
                    .sum();
                high + tail.iter().filter(|b| !b.is_ascii()).count()
            }
            Self::Utf16(input) => {
                let (blocks, tail) = input.as_chunks::<32>();
                let high: usize = blocks
                    .iter()
                    .map(|block| {
                        let units = wide::u16x32::from_array(*block);
                        let low = units.simd_ge(0x80).to_bitmask();
                        let high = units.simd_ge(0x800).to_bitmask();
                        (low.count_ones() + high.count_ones()) as usize
                    })
                    .sum();
                high + tail
                    .iter()
                    .map(|&u| usize::from(u >= 0x80) + usize::from(u >= 0x800))
                    .sum::<usize>()
            }
            Self::Utf8(_) => 0,
        };
        self.len().checked_add(extra)
    }

    pub(super) fn to_utf8(self) -> Option<String> {
        if let Self::Utf8(text) = self {
            return Some(text.to_owned());
        }
        let mut output = "\0".repeat(self.utf8_space()?);
        let (read, written) = self.convert_to_utf8(&mut output);
        assert_eq!(read, self.len());
        output.truncate(written);
        Some(output)
    }

    #[inline(always)]
    pub(super) fn narrow(self, out: &mut [u8; 64]) {
        let n = self.len();
        match self {
            Self::Latin1(slice) => out[..n].copy_from_slice(slice),
            Self::Utf16(slice) => {
                if let Some(first) = slice.first_chunk::<32>() {
                    out[..32].copy_from_slice(&first.map(|c| c.min(255) as u8));
                    out[n - 32..n].copy_from_slice(&slice.last_chunk::<32>().unwrap().map(|c| c.min(255) as u8));
                } else if let Some(first) = slice.first_chunk::<16>() {
                    out[..16].copy_from_slice(&first.map(|c| c.min(255) as u8));
                    out[n - 16..n].copy_from_slice(&slice.last_chunk::<16>().unwrap().map(|c| c.min(255) as u8));
                } else {
                    for (dst, unit) in out.iter_mut().zip(slice) {
                        *dst = (*unit).min(255) as u8;
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    // Copy an ASCII prefix in blocks, narrowing UTF-16 in parallel and
    // preserving the first non-ASCII offset in code units.
    #[inline]
    pub(super) fn project_ascii(self, output: &mut [u8]) -> usize {
        let mut start = 0;
        while start < self.len() {
            let out = output[start..].first_chunk_mut::<64>().unwrap();
            let end = (start + 64).min(self.len());
            self.slice(start..end).narrow(out);
            let mask = wide::u8x64::from_array(*out).to_bitmask();
            if mask != 0 {
                return start + mask.trailing_zeros() as usize;
            }
            start = end;
        }
        start
    }

    pub(crate) fn is_ascii(self) -> bool {
        match self {
            Self::Utf8(text) => text.is_ascii(),
            Self::Latin1(text) => text.is_ascii(),
            Self::Utf16(text) => text.iter().all(|unit| *unit <= 0x7f),
        }
    }
}

// Expand a mixed block of one- and two-byte UTF-8 sequences.
#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
pub(super) fn latin1_to_utf8(input: &[u8], output: &mut [u8]) -> usize {
    use wide::u8x16;
    static INDICES: [[u8; 16]; 256] = {
        let mut table = [[0; 16]; 256];
        let mut mask = 0;
        while mask < 256 {
            let mut j = 0;
            let mut lane = 0;
            while lane < 8 {
                table[mask][j] = lane * 2;
                j += 1;
                if mask & (1 << lane) != 0 {
                    table[mask][j] = lane * 2 + 1;
                    j += 1;
                }
                lane += 1;
            }
            mask += 1;
        }
        table
    };
    let mut written = 0;
    let (blocks, tail) = input.as_chunks::<16>();
    for chunk in blocks {
        let v = u8x16::from_array(*chunk);
        let mask = v.to_bitmask();
        let dst = &mut output[written..written + 32];
        if mask == 0 {
            dst[..16].copy_from_slice(chunk);
            written += 16;
            continue;
        }
        let first = v.simd_ge(128).select((v >> 6u32) | u8x16::splat(0xc0), v);
        let second = (v & u8x16::splat(63)) | u8x16::splat(0x80);
        let a = first.interleave_low(second);
        let b = first.interleave_high(second);
        if mask == 65535 {
            dst[..16].copy_from_slice(&a.to_array());
            dst[16..].copy_from_slice(&b.to_array());
        } else {
            let pos = 8 + (mask & 255).count_ones() as usize;
            dst[..16].copy_from_slice(&a.shuffle(u8x16::from_array(INDICES[(mask & 255) as usize])).to_array());
            dst[pos..pos + 16].copy_from_slice(&b.shuffle(u8x16::from_array(INDICES[(mask >> 8) as usize])).to_array());
        }
        written += 16 + mask.count_ones() as usize;
    }
    for &byte in tail {
        if byte.is_ascii() {
            output[written] = byte;
            written += 1;
        } else {
            output[written] = 0xc0 | (byte >> 6);
            output[written + 1] = 0x80 | (byte & 63);
            written += 2;
        }
    }
    written
}

#[cfg(any(target_feature = "ssse3", target_feature = "neon"))]
pub(super) fn utf16_to_utf8(mut input: &[u16], output: &mut [u8]) -> usize {
    use wide::{bytemuck::cast, u8x16, u16x16};
    #[inline(always)]
    fn narrow(v: u16x16) -> u8x16 {
        let [a, b] = cast(v);
        u8x16::narrow_i16x8(a, b)
    }
    const INDICES: [[u8; 16]; 256] = {
        let mut table = [[0; 16]; 256];
        let mut mask = 0;
        while mask < 256 {
            let mut j = 0;
            let mut lane = 0;
            while lane < 4 {
                table[mask][j] = lane * 4;
                j += 1;
                if mask & (1 << lane) != 0 {
                    table[mask][j] = lane * 4 + 1;
                    j += 1;
                }
                if mask & (16 << lane) != 0 {
                    table[mask][j] = lane * 4 + 2;
                    j += 1;
                }
                lane += 1;
            }
            mask += 1;
        }
        table
    };
    let mut written = 0;
    while let Some((chunk, rest)) = input.split_first_chunk::<16>() {
        let v = u16x16::from_array(*chunk);
        let non_ascii = v.simd_ge(128);
        let two = non_ascii.to_bitmask();
        let dst = &mut output[written..written + 52];
        if two == 0 {
            dst[..16].copy_from_slice(&narrow(v).to_array());
            written += 16;
            input = rest;
            continue;
        }
        if (v & u16x16::splat(0xf800)).simd_eq(0xd800).any() {
            // Eight surrogate pairs, each encoded in exactly four UTF-8 bytes.
            let pairs = u16x16::from_array([
                0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800, 0xdc00, 0xd800,
                0xdc00, 0xd800, 0xdc00,
            ]);
            if (v & u16x16::splat(0xfc00)).simd_eq(pairs).all() {
                use wide::u32x8;
                let pairs: u32x8 = cast(v & u16x16::splat(1023));
                #[cfg(target_endian = "little")]
                let code = (((pairs & u32x8::splat(1023)) << 10u32) | (pairs >> 16u32)) + u32x8::splat(65536);
                #[cfg(target_endian = "big")]
                let code = ((pairs & u32x8::splat(1023)) | ((pairs >> 16u32) << 10u32)) + u32x8::splat(65536);
                let utf8 = u32x8::splat(0x808080f0)
                    | (code >> 18u32)
                    | ((code >> 4u32) & u32x8::splat(0x3f00))
                    | ((code << 10u32) & u32x8::splat(0x3f0000))
                    | ((code << 24u32) & u32x8::splat(0x3f000000));
                let bytes: [u8; 32] = cast(utf8.to_array().map(u32::to_le_bytes));
                dst[..32].copy_from_slice(&bytes);
                written += 32;
                input = rest;
                continue;
            }
            let pair = chunk[15] & 0xfc00 == 0xd800 && rest.first().is_some_and(|&n| n & 0xfc00 == 0xdc00);
            let take = 16 + usize::from(pair);
            let (read, count) = encoding_rs::mem::convert_utf16_to_utf8_partial(&input[..take], dst);
            written += count;
            input = &input[read..];
            continue;
        }
        let triple = v.simd_ge(2048);
        let three = triple.to_bitmask();
        let end = (v & u16x16::splat(63)) | u16x16::splat(128);
        let mid = ((v >> 6u32) & u16x16::splat(63)) | u16x16::splat(128);
        let initial = triple.select((v >> 12u32) | u16x16::splat(224), mid | u16x16::splat(64));
        let x = narrow(non_ascii.select(initial, v));
        let y = narrow(triple.select(mid, end));
        let z = narrow(end);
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
        if three == 65535 {
            for (lane, bytes) in words.iter().enumerate() {
                let start = lane * 12;
                dst[start..start + 16].copy_from_slice(&bytes.shuffle(u8x16::from_array(INDICES[255])).to_array());
            }
            written += 48;
        } else if two == 65535 && three == 0 {
            dst[..16].copy_from_slice(&x.interleave_low(y).to_array());
            dst[16..32].copy_from_slice(&x.interleave_high(y).to_array());
            written += 32;
        } else {
            let mut offset = 0;
            for (lane, bytes) in words.iter().enumerate() {
                let bits = ((two >> (lane * 4)) & 15) | (((three >> (lane * 4)) & 15) << 4);
                let indices = u8x16::from_array(INDICES[bits as usize]);
                dst[offset..offset + 16].copy_from_slice(&bytes.shuffle(indices).to_array());
                offset += 4 + bits.count_ones() as usize;
            }
            written += offset;
        }
        input = rest;
    }
    if !input.is_empty() {
        let (read, count) = encoding_rs::mem::convert_utf16_to_utf8_partial(input, &mut output[written..]);
        assert_eq!(read, input.len());
        written += count;
    }
    written
}

/// A short, initialized scratch buffer can be checked in complete SIMD
/// blocks, including the ASCII padding after the last byte written.
#[inline]
pub(super) fn scratch_str(bytes: &[u8], written: usize) -> &str {
    let end = written.next_multiple_of(64).min(bytes.len());
    &simdutf8::basic::from_utf8(&bytes[..end]).expect("valid UTF-8 output")[..written]
}

/// Borrow a UTF-8 buffer, including the ASCII case. Validate even an ASCII
/// input since callers can construct Utf16StringUnits::Ascii from arbitrary bytes.
#[inline]
pub(super) fn validated_str(bytes: &[u8]) -> &str {
    if bytes.len() < 64 {
        str::from_utf8(bytes).expect("valid UTF-8 output")
    } else {
        simdutf8::basic::from_utf8(bytes).expect("valid UTF-8 output")
    }
}

impl<'a> From<ak::Utf16StringUnits<'a>> for UrlInput<'a> {
    #[inline]
    fn from(units: ak::Utf16StringUnits<'a>) -> Self {
        match units {
            ak::Utf16StringUnits::Ascii(bytes) => Self::Utf8(validated_str(bytes)),
            ak::Utf16StringUnits::Latin1(bytes) => Self::Latin1(bytes),
            ak::Utf16StringUnits::Utf16(units) => Self::Utf16(units),
        }
    }
}

impl<'a> From<ak::Utf16View<'a>> for UrlInput<'a> {
    fn from(view: ak::Utf16View<'a>) -> Self {
        match view {
            ak::Utf16View::Latin1(bytes) => Self::Latin1(bytes),
            ak::Utf16View::Utf16(units) => Self::Utf16(units),
        }
    }
}

impl<'a> From<&'a str> for UrlInput<'a> {
    fn from(text: &'a str) -> Self {
        Self::Utf8(text)
    }
}

impl<'a> From<&'a String> for UrlInput<'a> {
    fn from(text: &'a String) -> Self {
        Self::Utf8(text)
    }
}

impl<'a> From<&'a [u16]> for UrlInput<'a> {
    fn from(text: &'a [u16]) -> Self {
        Self::Utf16(text)
    }
}
