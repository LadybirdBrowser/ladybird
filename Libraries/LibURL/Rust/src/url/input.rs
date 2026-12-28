/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::parser::is_ascii_c0_control_or_space;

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

    pub(crate) fn char_length(self, character: char) -> usize {
        match self {
            Self::Utf8(_) => character.len_utf8(),
            Self::Latin1(_) => 1,
            Self::Utf16(_) => character.len_utf16(),
        }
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

    pub(crate) fn is_ascii(self) -> bool {
        match self {
            Self::Utf8(text) => text.is_ascii(),
            Self::Latin1(text) => text.is_ascii(),
            Self::Utf16(text) => text.iter().all(|unit| *unit <= 0x7f),
        }
    }

    pub(crate) fn trim_ascii_c0(self) -> Self {
        match self {
            Self::Utf8(text) => Self::Utf8(text.trim_matches(is_ascii_c0_control_or_space)),
            Self::Latin1(text) => Self::Latin1(trim_c0_control_or_space_code_units(text)),
            Self::Utf16(text) => Self::Utf16(trim_c0_control_or_space_code_units(text)),
        }
    }
}

fn trim_c0_control_or_space_code_units<T: Copy + Into<u32>>(units: &[T]) -> &[T] {
    let is_retained = |unit: &T| !char::from_u32((*unit).into()).is_some_and(is_ascii_c0_control_or_space);
    let start = units.iter().position(is_retained).unwrap_or(units.len());
    let end = units.iter().rposition(is_retained).map_or(start, |index| index + 1);
    &units[start..end]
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
