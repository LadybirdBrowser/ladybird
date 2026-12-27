/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The operations on AK's UTF-16 strings that the runtime needs and the ak crate does not provide. The ak crate only
//! exposes a string's storage, so new strings are built here by copying code units.

use core::hash::{Hash, Hasher};
use core::sync::atomic::Ordering;
use liballocator::{Element, Vector};

use ak::character_types::is_unicode_surrogate;
use ak::unicode_utils::{
    FIRST_SUPPLEMENTARY_PLANE_CODE_POINT, encode_utf16_surrogate_pair, is_utf16_high_surrogate, is_utf16_low_surrogate,
};
use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};

/// The longest string AK stores inline in its one-word representation, as ASCII.
pub const MAX_SHORT_STRING_BYTE_COUNT: usize = size_of::<usize>() - 1;

/// Mirrors AK::Detail::Utf16StringData::Flag::IsFlyString.
const IS_FLY_STRING_FLAG: u32 = 1 << 2;

/// Finds the first index in `candidates` equal to `target`, processing 8 code units at a time so LLVM emits SIMD
/// word comparisons (`pcmpeqw` / `cmeq`).
#[inline]
fn find_u16(candidates: &[u16], target: u16) -> Option<usize> {
    let (chunks, remainder) = candidates.as_chunks::<8>();
    for (chunk_index, chunk) in chunks.iter().enumerate() {
        let mut any = false;
        for &unit in chunk {
            any |= unit == target;
        }
        if any {
            for (lane, &unit) in chunk.iter().enumerate() {
                if unit == target {
                    return Some(chunk_index * 8 + lane);
                }
            }
        }
    }
    remainder
        .iter()
        .position(|&unit| unit == target)
        .map(|pos| chunks.len() * 8 + pos)
}

/// Mirrors AK::Span::index_of(): finds where `needle` first occurs in `haystack` at or after `start_offset`, comparing
/// the whole needle only where `find_first` finds its first element. The needle must be non-empty and fit in the
/// haystack after `start_offset`.
fn find_subslice<T: Copy + PartialEq>(
    haystack: &[T],
    needle: &[T],
    start_offset: usize,
    find_first: impl Fn(&[T], T) -> Option<usize>,
) -> Option<usize> {
    let (&first, rest) = needle.split_first().expect("the needle is not empty");
    if rest.is_empty() {
        return find_first(&haystack[start_offset..], first).map(|pos| start_offset + pos);
    }
    let last_possible_offset = haystack.len() - needle.len();
    let mut offset = start_offset;
    while offset <= last_possible_offset {
        offset += find_first(&haystack[offset..=last_possible_offset], first)?;
        if haystack[offset + 1..offset + needle.len()] == *rest {
            return Some(offset);
        }
        offset += 1;
    }
    None
}

/// How long a needle can be for a search in a haystack of the other width to copy it to the stack in that width. A
/// longer needle is compared as it is (see find_mixed_width_subslice()).
const MIXED_WIDTH_NEEDLE_STACK_CAPACITY: usize = 64;

/// Finds where `needle` first occurs in `haystack` at or after `start_offset` when the two have code units of different
/// widths, without a copy of the needle: `to_haystack_unit` gives a code unit of the needle in the width of the
/// haystack, if it fits. The needle must be non-empty and fit in the haystack after `start_offset`.
fn find_mixed_width_subslice<H: Copy + PartialEq, N: Copy>(
    haystack: &[H],
    needle: &[N],
    start_offset: usize,
    find_first: impl Fn(&[H], H) -> Option<usize>,
    to_haystack_unit: impl Fn(N) -> Option<H>,
) -> Option<usize> {
    let (&first, rest) = needle.split_first().expect("the needle is not empty");
    let first = to_haystack_unit(first)?;
    let last_possible_offset = haystack.len() - needle.len();
    let mut offset = start_offset;
    while offset <= last_possible_offset {
        offset += find_first(&haystack[offset..=last_possible_offset], first)?;
        if haystack[offset + 1..offset + needle.len()]
            .iter()
            .zip(rest)
            .all(|(&haystack_unit, &needle_unit)| to_haystack_unit(needle_unit) == Some(haystack_unit))
        {
            return Some(offset);
        }
        offset += 1;
    }
    None
}

#[inline]
fn find_byte_subslice(haystack: &[u8], needle: &[u8], start_offset: usize) -> Option<usize> {
    if let [byte] = *needle {
        return memchr::memchr(byte, &haystack[start_offset..]).map(|pos| start_offset + pos);
    }
    memchr::memmem::find(&haystack[start_offset..], needle).map(|pos| start_offset + pos)
}

/// Mirrors AK::Utf16View: a borrowed run of UTF-16 code units, stored either as Latin-1 bytes or as UTF-16.
#[derive(Clone, Copy, Debug)]
pub enum Utf16View<'a> {
    /// One byte per code unit, all of them ASCII.
    Ascii(&'a [u8]),
    /// One byte per code unit, which may be above U+007F.
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

impl<'a> Utf16View<'a> {
    pub const EMPTY: Utf16View<'static> = Utf16View::Ascii(&[]);

    pub fn from_units(units: Utf16StringUnits<'a>) -> Self {
        match units {
            Utf16StringUnits::Ascii(units) => Self::Ascii(units),
            Utf16StringUnits::Latin1(units) => Self::Latin1(units),
            Utf16StringUnits::Utf16(units) => Self::Utf16(units),
        }
    }

    #[inline]
    pub fn as_units(self) -> Utf16StringUnits<'a> {
        match self {
            Self::Ascii(units) => Utf16StringUnits::Ascii(units),
            Self::Latin1(units) => Utf16StringUnits::Latin1(units),
            Self::Utf16(units) => Utf16StringUnits::Utf16(units),
        }
    }

    #[inline]
    pub fn contains_code_unit(self, target: u16) -> bool {
        match self {
            Self::Ascii(units) => {
                u8::try_from(target).is_ok_and(|byte| byte < 0x80 && memchr::memchr(byte, units).is_some())
            }
            Self::Latin1(units) => u8::try_from(target).is_ok_and(|byte| memchr::memchr(byte, units).is_some()),
            Self::Utf16(units) => find_u16(units, target).is_some(),
        }
    }

    #[inline]
    pub fn of_string(string: &'a Utf16String) -> Self {
        Self::from_units(string.as_units())
    }

    #[inline]
    pub fn of_fly_string(string: &'a Utf16FlyString) -> Self {
        Self::from_units(string.as_units())
    }

    pub fn length_in_code_units(self) -> usize {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => units.len(),
            Self::Utf16(units) => units.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.length_in_code_units() == 0
    }

    pub fn has_ascii_storage(self) -> bool {
        matches!(self, Self::Ascii(_))
    }

    pub fn is_ascii(self) -> bool {
        match self {
            Self::Ascii(_) => true,
            // NB: A substring of Latin-1 storage that is not ASCII may still be ASCII itself.
            Self::Latin1(units) => units.is_ascii(),
            Self::Utf16(units) => units.iter().all(|&code_unit| code_unit < 0x80),
        }
    }

    pub fn code_unit_at(self, index: usize) -> u16 {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => u16::from(units[index]),
            Self::Utf16(units) => units[index],
        }
    }

    #[inline]
    pub fn substring_view(self, code_unit_offset: usize, code_unit_length: usize) -> Self {
        let range = code_unit_offset..code_unit_offset + code_unit_length;
        match self {
            Self::Ascii(units) => Self::Ascii(&units[range]),
            Self::Latin1(units) => Self::Latin1(&units[range]),
            Self::Utf16(units) => Self::Utf16(&units[range]),
        }
    }

    pub fn code_units(self) -> CodeUnits<'a> {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => CodeUnits::Ascii(units.iter()),
            Self::Utf16(units) => CodeUnits::Utf16(units.iter()),
        }
    }

    /// Lends the code units to `callback` as UTF-16, widening Latin-1 storage on the stack when it is short.
    pub fn with_utf16_code_units<R>(self, callback: impl FnOnce(&[u16]) -> R) -> R {
        const STACK_CAPACITY: usize = 64;
        match self {
            Self::Utf16(units) => callback(units),
            Self::Ascii(units) | Self::Latin1(units) if units.len() <= STACK_CAPACITY => {
                let mut widened = [0; STACK_CAPACITY];
                for (wide, &unit) in widened.iter_mut().zip(units) {
                    *wide = u16::from(unit);
                }
                callback(&widened[..units.len()])
            }
            Self::Ascii(units) | Self::Latin1(units) => {
                callback(&units.iter().map(|&unit| u16::from(unit)).collect::<Vec<_>>())
            }
        }
    }

    pub fn append_to(self, code_units: &mut Vector<u16>) {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => {
                code_units.extend(units.iter().copied().map(u16::from));
            }
            Self::Utf16(units) => code_units.extend_from_slice(units),
        }
    }

    pub fn to_utf16_string(self) -> Utf16String {
        match self {
            Self::Ascii(units) => Utf16String::from_utf8(ascii_as_str(units)),
            Self::Latin1(units) => Utf16String::from_latin1(units),
            Self::Utf16(units) => Utf16String::from_utf16(units),
        }
    }

    pub fn to_utf16_fly_string(self) -> Utf16FlyString {
        match self {
            Self::Ascii(units) => Utf16FlyString::from_utf8(ascii_as_str(units)),
            Self::Latin1(_) => self.with_utf16_code_units(Utf16FlyString::from_utf16),
            Self::Utf16(units) => Utf16FlyString::from_utf16(units),
        }
    }

    /// Converts to UTF-8, replacing unpaired surrogates with U+FFFD like AK::Utf16View::to_utf8.
    pub fn to_utf8(self) -> String {
        match self {
            Self::Ascii(units) => ascii_as_str(units).to_owned(),
            Self::Latin1(units) => units.iter().map(|&unit| char::from(unit)).collect(),
            Self::Utf16(units) => String::from_utf16_lossy(units),
        }
    }

    pub fn to_utf8_if_well_formed(self) -> Option<String> {
        match self {
            Self::Utf16(units) => String::from_utf16(units).ok(),
            _ => Some(self.to_utf8()),
        }
    }

    /// Appends the string to `output` as UTF-8 with each unpaired surrogate encoded as a three-byte sequence of its
    /// own (WTF-8), the bytes AK::StringBuilder produces when it appends a Utf16View.
    pub fn append_as_wtf8_to(self, output: &mut Vec<u8>) {
        let units = match self {
            Self::Ascii(units) => {
                output.extend_from_slice(units);
                return;
            }
            Self::Latin1(units) => {
                for &unit in units {
                    let mut buffer = [0; 4];
                    output.extend_from_slice(char::from(unit).encode_utf8(&mut buffer).as_bytes());
                }
                return;
            }
            Self::Utf16(units) => units,
        };
        for decoded in char::decode_utf16(units.iter().copied()) {
            match decoded {
                Ok(character) => {
                    let mut buffer = [0; 4];
                    output.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
                }
                Err(error) => {
                    let surrogate = error.unpaired_surrogate();
                    output.extend_from_slice(&[
                        0xE0 | (surrogate >> 12) as u8,
                        0x80 | ((surrogate >> 6) & 0x3F) as u8,
                        0x80 | (surrogate & 0x3F) as u8,
                    ]);
                }
            }
        }
    }

    pub fn to_wtf8(self) -> Vec<u8> {
        let mut output = Vec::with_capacity(self.length_in_code_units());
        self.append_as_wtf8_to(&mut output);
        output
    }

    /// Mirrors AK::Utf16View::is_code_unit_less_than: compares the code units in order, and a proper prefix is less.
    pub fn is_code_unit_less_than(self, other: Utf16View<'_>) -> bool {
        let common_length = self.length_in_code_units().min(other.length_in_code_units());

        for position in 0..common_length {
            let this_code_unit = self.code_unit_at(position);
            let other_code_unit = other.code_unit_at(position);

            if this_code_unit != other_code_unit {
                return this_code_unit < other_code_unit;
            }
        }

        self.length_in_code_units() < other.length_in_code_units()
    }

    pub fn starts_with(self, prefix: Utf16View<'_>) -> bool {
        prefix.length_in_code_units() <= self.length_in_code_units()
            && self.substring_view(0, prefix.length_in_code_units()) == prefix
    }

    /// Mirrors AK::Utf16View::equals_ignoring_ascii_case: equal code units once ASCII letters are lowercased.
    pub fn equals_ignoring_ascii_case(self, other: Utf16View<'_>) -> bool {
        let to_ascii_lowercase = |code_unit: u16| {
            if (u16::from(b'A')..=u16::from(b'Z')).contains(&code_unit) {
                code_unit + 0x20
            } else {
                code_unit
            }
        };
        self.length_in_code_units() == other.length_in_code_units()
            && self
                .code_units()
                .zip(other.code_units())
                .all(|(this_code_unit, other_code_unit)| {
                    to_ascii_lowercase(this_code_unit) == to_ascii_lowercase(other_code_unit)
                })
    }

    pub fn ends_with_code_unit(self, code_unit: u16) -> bool {
        !self.is_empty() && self.code_unit_at(self.length_in_code_units() - 1) == code_unit
    }

    /// Mirrors AK::Utf16View::find_code_unit_offset(Utf16View const&, size_t): the first offset at or after
    /// `start_offset` where `needle` occurs, which an empty needle does at `start_offset` itself unless that is past
    /// the end.
    pub fn find_code_unit_offset(self, needle: Utf16View<'_>, start_offset: usize) -> Option<usize> {
        let needle_length = needle.length_in_code_units();
        let maximum_offset = start_offset.checked_add(needle_length)?;
        if maximum_offset > self.length_in_code_units() {
            return None;
        }

        if needle_length == 0 {
            return Some(start_offset);
        }

        // NB: A needle as long as the rest of the haystack can only be there, which needs no search.
        if self.length_in_code_units() - start_offset == needle_length {
            return (self.substring_view(start_offset, needle_length) == needle).then_some(start_offset);
        }

        match (self, needle) {
            (Self::Ascii(haystack) | Self::Latin1(haystack), Utf16View::Ascii(needle) | Utf16View::Latin1(needle)) => {
                find_byte_subslice(haystack, needle, start_offset)
            }
            (Self::Utf16(haystack), Utf16View::Utf16(needle)) => {
                find_subslice(haystack, needle, start_offset, find_u16)
            }
            (Self::Utf16(haystack), Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes)) => {
                if bytes.len() > MIXED_WIDTH_NEEDLE_STACK_CAPACITY {
                    return find_mixed_width_subslice(haystack, bytes, start_offset, find_u16, |byte| {
                        Some(u16::from(byte))
                    });
                }
                needle.with_utf16_code_units(|wide_needle| find_subslice(haystack, wide_needle, start_offset, find_u16))
            }
            (Self::Ascii(haystack) | Self::Latin1(haystack), Utf16View::Utf16(needle)) => {
                if needle.len() > MIXED_WIDTH_NEEDLE_STACK_CAPACITY {
                    return find_mixed_width_subslice(
                        haystack,
                        needle,
                        start_offset,
                        |haystack, byte| memchr::memchr(byte, haystack),
                        |unit| u8::try_from(unit).ok(),
                    );
                }
                let mut narrowed = [0u8; MIXED_WIDTH_NEEDLE_STACK_CAPACITY];
                for (byte, &unit) in narrowed.iter_mut().zip(needle) {
                    // NB: A haystack of bytes has no code unit above U+00FF.
                    *byte = u8::try_from(unit).ok()?;
                }
                find_byte_subslice(haystack, &narrowed[..needle.len()], start_offset)
            }
        }
    }

    /// Mirrors AK::Utf16View::validate(): whether the code units are well-formed UTF-16, without unpaired surrogates.
    pub fn validate(self) -> bool {
        match self {
            Self::Ascii(_) | Self::Latin1(_) => true,
            Self::Utf16(units) => ak::validate_utf16(units),
        }
    }

    /// Mirrors AK::Utf16View::trim(): the view without the leading and/or trailing code units that are in
    /// `code_units`.
    pub fn trim(self, code_units: &[u16], mode: TrimMode) -> Self {
        let mut substring_start = 0;
        let mut substring_end = self.length_in_code_units();

        if matches!(mode, TrimMode::Left | TrimMode::Both) {
            while substring_start < substring_end && code_units.contains(&self.code_unit_at(substring_start)) {
                substring_start += 1;
            }
        }

        if matches!(mode, TrimMode::Right | TrimMode::Both) {
            while substring_end > substring_start && code_units.contains(&self.code_unit_at(substring_end - 1)) {
                substring_end -= 1;
            }
        }

        self.substring_view(substring_start, substring_end - substring_start)
    }

    /// The index an array-index string stands for, if it is one: the canonical decimal form of an integer below u32::MAX,
    /// which a PropertyKey stores as a number.
    pub fn as_array_index(self) -> Option<u32> {
        let length = self.length_in_code_units();
        if length == 0 || length > 10 {
            return None;
        }
        let first_code_unit = self.code_unit_at(0);
        let is_ascii_digit = |code_unit: u16| (u16::from(b'0')..=u16::from(b'9')).contains(&code_unit);
        if !is_ascii_digit(first_code_unit) || (first_code_unit == u16::from(b'0') && length > 1) {
            return None;
        }
        let mut index: u32 = 0;
        for code_unit in self.code_units() {
            if !is_ascii_digit(code_unit) {
                return None;
            }
            index = index
                .checked_mul(10)?
                .checked_add(u32::from(code_unit - u16::from(b'0')))?;
        }
        (index < u32::MAX).then_some(index)
    }

    /// The text in lowercase, with ICU's full case mapping in the root locale, which no language tailors.
    #[cfg(not(test))]
    pub fn to_lowercase(self) -> Option<Utf16String> {
        if let Self::Ascii(units) = self {
            return Some(Utf16String::from_ascii_with(units.len(), |storage| {
                for (byte, unit) in storage.iter_mut().zip(units) {
                    *byte = unit.to_ascii_lowercase();
                }
            }));
        }
        crate::unicode::apply_case_mapping(self, crate::unicode::CaseMapping::Lowercase, None, false)
    }

    /// The text in uppercase, with ICU's full case mapping in the root locale, which no language tailors.
    #[cfg(not(test))]
    pub fn to_uppercase(self) -> Option<Utf16String> {
        if let Self::Ascii(units) = self {
            return Some(Utf16String::from_ascii_with(units.len(), |storage| {
                for (byte, unit) in storage.iter_mut().zip(units) {
                    *byte = unit.to_ascii_uppercase();
                }
            }));
        }
        crate::unicode::apply_case_mapping(self, crate::unicode::CaseMapping::Uppercase, None, false)
    }
}

/// Mirrors AK::TrimMode.
impl<'a> From<&'a Utf16String> for Utf16View<'a> {
    fn from(string: &'a Utf16String) -> Self {
        Self::of_string(string)
    }
}

impl From<Utf16View<'_>> for Utf16String {
    fn from(view: Utf16View<'_>) -> Self {
        view.to_utf16_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimMode {
    Left,
    Right,
    Both,
}

/// Whether a code unit is one that a JSON string cannot hold as it is: a quotation mark, a reverse solidus or a
/// control character.
pub fn is_json_special_code_unit(code_unit: u32) -> bool {
    (code_unit < 0x20) | (code_unit == 0x22) | (code_unit == 0x5C)
}

/// The high bit of the first special byte in this word is set in the result. Bits in later
/// bytes can be set as well. A word with no special bytes gives zero.
#[inline(always)]
fn json_special_byte_lanes(word: u64) -> u64 {
    const LOWEST_BITS: u64 = 0x0101_0101_0101_0101;
    const HIGHEST_BITS: u64 = LOWEST_BITS << 7;
    let is_zero = |lanes: u64| lanes.wrapping_sub(LOWEST_BITS) & !lanes;
    let quotation_marks = is_zero(word ^ (LOWEST_BITS * 0x22));
    let reverse_solidi = is_zero(word ^ (LOWEST_BITS * 0x5C));
    let control_characters = word.wrapping_sub(LOWEST_BITS * 0x20) & !word;
    (quotation_marks | reverse_solidi | control_characters) & HIGHEST_BITS
}

#[cfg(target_feature = "avx512bw")]
type JsonBytes = wide::u8x64;
#[cfg(all(target_feature = "avx2", not(target_feature = "avx512bw")))]
type JsonBytes = wide::u8x32;
#[cfg(not(any(target_feature = "avx2", target_feature = "avx512bw")))]
type JsonBytes = wide::u8x16;

const JSON_BLOCK_SIZE: usize = JsonBytes::LANES as usize;

macro_rules! json_special_bytes {
    ($block:ty, $bytes:expr) => {{
        let bytes = <$block>::from_array($bytes);
        bytes.simd_lt(<$block>::splat(0x20))
            | bytes.simd_eq(<$block>::splat(b'"'))
            | bytes.simd_eq(<$block>::splat(b'\\'))
    }};
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
#[inline(always)]
fn first_json_byte_lane(matches: wide::u8x16) -> Option<usize> {
    // OPTIMIZATION: On NEON a single narrowing shift (SHRN) retains four bits
    //               from each byte of the comparison. Keep the low byte of
    //               each shifted pair, then look for the first nonzero nibble.
    let pairs: wide::u16x8 = bytemuck::cast(matches);
    let shifted: wide::u8x16 = bytemuck::cast(pairs >> 4u32);
    let packed = shifted.shuffle(wide::u8x16::from_array([
        0, 2, 4, 6, 8, 10, 12, 14, 0, 2, 4, 6, 8, 10, 12, 14,
    ]));
    let mask = bytemuck::cast::<_, [u64; 2]>(packed)[0];
    (mask != 0).then(|| (mask.trailing_zeros() / 4) as usize)
}

/// OPTIMIZATION: The same comparisons find the end of a string in the parser and the next character
///               to escape in the serializer.
#[inline(always)]
fn first_json_special_byte(bytes: &[u8; JSON_BLOCK_SIZE]) -> Option<usize> {
    let matches = json_special_bytes!(JsonBytes, *bytes);
    #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
    {
        first_json_byte_lane(matches)
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little")))]
    {
        let mask = matches.to_bitmask();
        (mask != 0).then(|| mask.trailing_zeros() as usize)
    }
}

/// The position of the first quote, backslash or control character, or the end of the text.
#[inline]
pub(crate) fn latin1_json_special_code_unit_position(bytes: &[u8]) -> usize {
    let mut remaining = bytes;
    while let Some((chunk, tail)) = remaining.split_first_chunk::<JSON_BLOCK_SIZE>() {
        if let Some(position) = first_json_special_byte(chunk) {
            return bytes.len() - remaining.len() + position;
        }
        remaining = tail;
    }
    bytes.len() - remaining.len() + first_json_special_byte_in_tail(remaining)
}

// NB: Keep the tail out of the parser's loop. A closing quote usually occurs well before the end of the input.
#[inline(never)]
fn first_json_special_byte_in_tail(bytes: &[u8]) -> usize {
    let (chunks, rest) = bytes.as_chunks::<8>();
    for (index, chunk) in chunks.iter().enumerate() {
        let lanes = json_special_byte_lanes(u64::from_le_bytes(*chunk));
        if lanes != 0 {
            return index * 8 + (lanes.trailing_zeros() / 8) as usize;
        }
    }
    chunks.len() * 8
        + rest
            .iter()
            .position(|&byte| is_json_special_code_unit(u32::from(byte)))
            .unwrap_or(rest.len())
}

/// OPTIMIZATION: The last block overlaps the previous one so the tail needs no scalar loop.
///               For shorter strings check overlapping loads of half the block size or smaller.
#[inline]
fn latin1_has_json_special_code_unit(bytes: &[u8]) -> bool {
    let word = if let Some(last) = bytes.last_chunk::<JSON_BLOCK_SIZE>() {
        let mut remaining = bytes;
        while remaining.len() > JSON_BLOCK_SIZE {
            let (block, tail) = remaining.split_first_chunk().expect("at least one block remains");
            if first_json_special_byte(block).is_some() {
                return true;
            }
            remaining = tail;
        }
        return first_json_special_byte(last).is_some();
    } else if let (Some(first), Some(last)) = (bytes.first_chunk::<32>(), bytes.last_chunk::<32>()) {
        return (json_special_bytes!(wide::u8x32, *first) | json_special_bytes!(wide::u8x32, *last)).any();
    } else if let (Some(first), Some(last)) = (bytes.first_chunk::<16>(), bytes.last_chunk::<16>()) {
        return (json_special_bytes!(wide::u8x16, *first) | json_special_bytes!(wide::u8x16, *last)).any();
    } else if let (Some(first), Some(last)) = (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) {
        return json_special_bytes!(wide::u8x16, bytemuck::cast([*first, *last])).any();
    } else if let (Some(first), Some(last)) = (bytes.first_chunk::<4>(), bytes.last_chunk::<4>()) {
        u64::from(u32::from_le_bytes(*first)) | (u64::from(u32::from_le_bytes(*last)) << 32)
    } else if let (Some(first), Some(last)) = (bytes.first_chunk::<2>(), bytes.last_chunk::<2>()) {
        // NB: The lanes that no byte fills hold spaces, which are not special.
        u64::from(u16::from_le_bytes(*first)) | (u64::from(u16::from_le_bytes(*last)) << 16) | 0x2020_2020_0000_0000
    } else if bytes.len() == 1 {
        return is_json_special_code_unit(u32::from(bytes[0]));
    } else {
        return false;
    };
    json_special_byte_lanes(word) != 0
}

/// https://tc39.es/ecma262/#sec-unicodeescape
const fn json_unicode_escape(unit: u16) -> [u8; 6] {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    [
        b'\\',
        b'u',
        HEX_DIGITS[(unit >> 12) as usize],
        HEX_DIGITS[((unit >> 8) & 0xf) as usize],
        HEX_DIGITS[((unit >> 4) & 0xf) as usize],
        HEX_DIGITS[(unit & 0xf) as usize],
    ]
}

/// The JSON spelling of each Latin-1 character, with its length in the last byte.
/// https://tc39.es/ecma262/#table-json-single-character-escapes
const JSON_ESCAPES: [u64; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let byte = i as u8;
        let escape = match byte {
            0x08 => b'b',
            0x09 => b't',
            0x0a => b'n',
            0x0c => b'f',
            0x0d => b'r',
            b'"' | b'\\' => byte,
            _ => 0,
        };
        table[i] = u64::from_le_bytes(if escape != 0 {
            [b'\\', escape, 0, 0, 0, 0, 0, 2]
        } else if byte < 0x20 {
            let [a, b, c, d, e, f] = json_unicode_escape(byte as u16);
            [a, b, c, d, e, f, 0, 6]
        } else {
            [byte, 0, 0, 0, 0, 0, 0, 1]
        });
        i += 1;
    }
    table
};

/// OPTIMIZATION: In a block with escapes, store a whole word for each byte and advance only by
///               the length of its spelling. The last store can extend two units past the longest
///               spelling, and only the characters up to the final length go into the result.
#[inline(never)]
fn append_escaped_latin1<T: Element + Copy + From<u8>>(
    output: &mut CodeUnitBuffer<T>,
    units: &[u8],
    mut remaining: usize,
) -> Option<()> {
    let mut buffer = [T::from(0); JSON_BLOCK_SIZE * 6 + 2];
    for chunk in units.chunks(JSON_BLOCK_SIZE) {
        if let Some(block) = chunk.first_chunk()
            && first_json_special_byte(block).is_none()
        {
            for (dest, &byte) in buffer.iter_mut().zip(block) {
                *dest = T::from(byte);
            }
            output.extend_from_slice(&buffer[..JSON_BLOCK_SIZE]);
            continue;
        }
        let mut length = 0;
        for &byte in chunk {
            let spelling = JSON_ESCAPES[usize::from(byte)];
            buffer[length..length + 8].copy_from_slice(&spelling.to_le_bytes().map(T::from));
            length += (spelling >> 56) as usize;
        }
        remaining = remaining.checked_sub(length - chunk.len())?;
        output.extend_from_slice(&buffer[..length]);
    }
    Some(())
}

#[inline(always)]
fn json_special_unit_mask<const CHECK_SURROGATES: bool>(units: wide::u16x8) -> u32 {
    use wide::u16x8;
    let mut special =
        units.simd_lt(u16x8::splat(0x20)) | units.simd_eq(u16x8::splat(0x22)) | units.simd_eq(u16x8::splat(0x5c));
    if CHECK_SURROGATES {
        special |= (units & u16x8::splat(0xf800)).simd_eq(u16x8::splat(0xd800));
    }
    special.to_bitmask()
}

/// UTF-16 strings need the same checks when parsing and quoting JSON, except that
/// quoting also has to find surrogates to decide whether to escape them.
#[inline]
pub(crate) fn utf16_json_special_code_unit_position<const CHECK_SURROGATES: bool>(units: &[u16]) -> Option<usize> {
    #[cfg(target_feature = "avx512bw")]
    type Block = wide::u16x32;
    #[cfg(not(target_feature = "avx512bw"))]
    type Block = wide::u16x16;

    let mut remaining = units;
    while let Some((chunk, tail)) = remaining.split_first_chunk::<{ Block::LANES as usize }>() {
        let words = Block::from_array(*chunk);
        let special =
            words.simd_lt(Block::splat(0x20)) | words.simd_eq(Block::splat(0x22)) | words.simd_eq(Block::splat(0x5c));
        #[cfg(all(target_arch = "aarch64", target_feature = "neon", target_endian = "little"))]
        if !CHECK_SURROGATES {
            // OPTIMIZATION: Each comparison sets both bytes of its lane alike.
            //               Take every other byte (UZP1) and use the same test as for Latin-1.
            let bytes: [u8; 32] = bytemuck::cast(special);
            let lanes = wide::u8x16::from_array(core::array::from_fn(|i| bytes[i * 2]));
            if let Some(position) = first_json_byte_lane(lanes) {
                return Some(units.len() - remaining.len() + position);
            }
            remaining = tail;
            continue;
        }
        let matches = if CHECK_SURROGATES {
            special | (words & Block::splat(0xf800)).simd_eq(Block::splat(0xd800))
        } else {
            special
        };
        let mut mask = matches.to_bitmask();
        if CHECK_SURROGATES && mask != 0 {
            // OPTIMIZATION: Clear both bits of each complete pair. Leave a high surrogate
            //               in the last lane for the caller to check against the next block.
            let prefix = words & Block::splat(0xfc00);
            let high = prefix.simd_eq(Block::splat(0xd800)).to_bitmask();
            let low = prefix.simd_eq(Block::splat(0xdc00)).to_bitmask();
            let pairs = high & (low >> 1);
            mask &= !(pairs | (pairs << 1));
        }
        if mask != 0 {
            return Some(units.len() - remaining.len() + mask.trailing_zeros() as usize);
        }
        remaining = tail;
    }
    while let Some((chunk, tail)) = remaining.split_first_chunk::<8>() {
        let mask = json_special_unit_mask::<CHECK_SURROGATES>(wide::u16x8::from_array(*chunk));
        if mask != 0 {
            return Some(units.len() - remaining.len() + mask.trailing_zeros() as usize);
        }
        remaining = tail;
    }
    // Four to seven units fit in two overlapping loads. A hit in the overlap
    // always wins in the first half, so only adjust indices in the second.
    if let (Some(&[a, b, c, d]), Some(&[e, f, g, h])) = (remaining.first_chunk(), remaining.last_chunk()) {
        let mask = json_special_unit_mask::<CHECK_SURROGATES>(wide::u16x8::from_array([a, b, c, d, e, f, g, h]));
        if mask == 0 {
            return None;
        }
        let index = mask.trailing_zeros() as usize;
        return Some(if index < 4 {
            units.len() - remaining.len() + index
        } else {
            units.len() - (8 - index)
        });
    }
    // In the scalar tail, a single comparison rules out all JSON escapes
    // above the backslash except for unpaired surrogates.
    remaining
        .iter()
        .position(|&unit| {
            (unit <= u16::from(b'\\') && is_json_special_code_unit(u32::from(unit)))
                || (CHECK_SURROGATES && is_unicode_surrogate(u32::from(unit)))
        })
        .map(|offset| units.len() - remaining.len() + offset)
}

/// Valid surrogate pairs are part of the ordinary run, so copy them together with the surrounding text.
fn utf16_json_escape_position(units: &[u16]) -> Option<usize> {
    let mut position = 0;
    loop {
        position += utf16_json_special_code_unit_position::<true>(&units[position..])?;
        let start = position;
        while let [high, low, ..] = &units[position..]
            && is_utf16_high_surrogate(*high)
            && is_utf16_low_surrogate(*low)
        {
            position += 2;
        }
        if position == start {
            return Some(position);
        }
    }
}

/// Keep the initialized storage separate from the length of the result. Appending a
/// short string can then use checked fixed-size stores anywhere in the unused space.
struct CodeUnitBuffer<T: Element> {
    storage: Vector<T>,
    length: usize,
}

impl<T: Element + Copy + From<u8>> CodeUnitBuffer<T> {
    // NB: The requested capacity can be an upper bound. Only initialize storage a chunk at a time,
    //     so reserving space for a large result does not touch every page up front.
    const INITIALIZATION_CHUNK: usize = 16 * 1024;

    fn with_capacity(capacity: usize) -> Self {
        let mut storage = Vector::with_capacity(capacity);
        storage.resize(capacity.min(Self::INITIALIZATION_CHUNK), T::from(0));
        Self { storage, length: 0 }
    }

    fn capacity(&self) -> usize {
        self.storage.capacity()
    }

    #[inline]
    fn reserve(&mut self, additional: usize) {
        if additional > self.storage.len() - self.length {
            self.grow(additional);
        }
    }

    #[inline(never)]
    fn grow(&mut self, additional: usize) {
        let end = self
            .length
            .checked_add(additional)
            .expect("a string length fits in usize");
        self.storage.reserve(end - self.storage.len());
        self.storage.resize(
            self.storage
                .capacity()
                .min(end.saturating_add(Self::INITIALIZATION_CHUNK)),
            T::from(0),
        );
    }

    #[inline(always)]
    fn append_space(&mut self, count: usize) -> &mut [T] {
        let start = self.length;
        if count > self.storage.len() - start {
            self.grow(count);
        }
        self.length = start + count;
        &mut self.storage[start..self.length]
    }

    #[inline]
    fn push(&mut self, value: T) {
        if self.length == self.storage.len() {
            self.grow(1);
        }
        self.storage[self.length] = value;
        self.length += 1;
    }

    #[inline]
    fn extend_from_slice(&mut self, values: &[T]) {
        self.append_space(values.len()).copy_from_slice(values);
    }

    /// Appends the last `length` units `count` more times.
    fn append_copies_of_end(&mut self, length: usize, count: usize) {
        let start = self.length - length;
        self.append_space(length * count);
        let copies = &mut self.storage[start..self.length];
        // OPTIMIZATION: Each copy takes all the copies made so far, so that long results take few of them.
        let mut copied = length;
        while copied < copies.len() {
            let (source, target) = copies.split_at_mut(copied);
            let next = copied.min(target.len());
            target[..next].copy_from_slice(&source[..next]);
            copied += next;
        }
    }

    fn extend(&mut self, values: impl Iterator<Item = T>) {
        self.reserve(values.size_hint().0);
        for value in values {
            self.push(value);
        }
    }

    fn truncate(&mut self, length: usize) {
        self.length = self.length.min(length);
    }

    fn as_slice(&self) -> &[T] {
        &self.storage[..self.length]
    }
}

impl<T: Element + Copy + From<u8>> core::ops::Deref for CodeUnitBuffer<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

/// Appends bytes to Latin-1 or UTF-16 storage, widening each byte if needed.
#[inline(always)]
fn extend_from_short_slice<T: Element + Copy + From<u8>>(units: &mut CodeUnitBuffer<T>, source: &[u8]) {
    #[inline(never)]
    fn extend_slow<T: Element + Copy + From<u8>>(units: &mut CodeUnitBuffer<T>, source: &[u8]) {
        let target = units.append_space(source.len());
        copy_bytes(target, source);
    }
    let length = source.len();
    let remaining = &mut units.storage[units.length..];
    if length > 32 || length > remaining.len() {
        return extend_slow(units, source);
    }
    let target = &mut remaining[..length];
    copy_short_bytes(target, source);
    units.length += length;
}

#[inline(always)]
fn copy_short_bytes<T: Copy + From<u8>>(target: &mut [T], source: &[u8]) {
    // OPTIMIZATION: Two overlapping fixed-size copies cover the whole input, and widening
    //               the bytes of each chunk together compiles to a SIMD conversion.
    #[inline(always)]
    fn copy_ends<const N: usize, T: Copy + From<u8>>(target: &mut [T], source: &[u8]) {
        let head = source.first_chunk::<N>().unwrap();
        let tail = source.last_chunk::<N>().unwrap();
        let head = core::array::from_fn(|i| T::from(head[i]));
        let tail = core::array::from_fn(|i| T::from(tail[i]));
        *target.first_chunk_mut::<N>().unwrap() = head;
        *target.last_chunk_mut::<N>().unwrap() = tail;
    }

    match source.len() {
        0 => {}
        1 => target[0] = T::from(source[0]),
        2 => target.copy_from_slice(&[T::from(source[0]), T::from(source[1])]),
        3 => target.copy_from_slice(&[T::from(source[0]), T::from(source[1]), T::from(source[2])]),
        4..=7 => copy_ends::<4, T>(target, source),
        8..=16 => copy_ends::<8, T>(target, source),
        17..=32 => copy_ends::<16, T>(target, source),
        _ => unreachable!("short copies are at most 32 bytes"),
    }
}

#[inline(always)]
fn append_json_bytes<T: Element + Copy + From<u8>>(
    output: &mut CodeUnitBuffer<T>,
    source: &[u8],
    remaining: usize,
    needs_escapes: bool,
) -> Option<()> {
    let quote = T::from(b'"');
    if needs_escapes {
        output.push(quote);
        append_escaped_latin1(output, source, remaining)?;
        output.push(quote);
        return Some(());
    }

    // OPTIMIZATION: Make room for both quotes and the entire run, then fill it in one go.
    let [open, text @ .., close] = output.append_space(source.len() + 2) else {
        unreachable!("the quotes always fit");
    };
    *open = quote;
    *close = quote;
    if source.len() <= 32 {
        copy_short_bytes(text, source);
    } else {
        copy_bytes(text, source);
    }
    Some(())
}

#[inline(never)]
fn copy_bytes<T: Copy + From<u8>>(target: &mut [T], source: &[u8]) {
    for (unit, &byte) in target.iter_mut().zip(source) {
        *unit = T::from(byte);
    }
}

/// The most code units a string can have. Unicode libraries measure text with a signed 32-bit integer, and this leaves
/// room to join two strings of this length before such a measure overflows.
pub const MAX_STRING_LENGTH: usize = (1 << 30) - 2;

/// Mirrors AK::Utf16StringBuilder: collects code units as Latin-1 bytes until one of them is above U+00FF, and builds a
/// string with one byte per code unit when none of them is.
pub struct Utf16StringBuilder {
    storage: BuilderStorage,
}

enum BuilderStorage {
    Latin1(CodeUnitBuffer<u8>),
    Utf16(CodeUnitBuffer<u16>),
}

impl Default for Utf16StringBuilder {
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl Utf16StringBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            storage: BuilderStorage::Latin1(CodeUnitBuffer::with_capacity(capacity)),
        }
    }

    pub fn with_utf16_capacity(capacity: usize) -> Self {
        Self {
            storage: BuilderStorage::Utf16(CodeUnitBuffer::with_capacity(capacity)),
        }
    }

    pub fn is_empty(&self) -> bool {
        match &self.storage {
            BuilderStorage::Latin1(bytes) => bytes.length == 0,
            BuilderStorage::Utf16(code_units) => code_units.length == 0,
        }
    }

    pub fn len(&self) -> usize {
        match &self.storage {
            BuilderStorage::Latin1(bytes) => bytes.length,
            BuilderStorage::Utf16(code_units) => code_units.length,
        }
    }

    pub fn as_view(&self) -> Utf16View<'_> {
        match &self.storage {
            BuilderStorage::Latin1(bytes) => Utf16View::Latin1(bytes),
            BuilderStorage::Utf16(code_units) => Utf16View::Utf16(code_units),
        }
    }

    pub fn truncate(&mut self, length: usize) {
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) => bytes.truncate(length),
            BuilderStorage::Utf16(code_units) => code_units.truncate(length),
        }
    }

    /// The code units as UTF-16, widening the Latin-1 bytes collected so far the first time a code unit is above
    /// U+00FF.
    fn utf16_code_units(&mut self, additional: usize) -> &mut CodeUnitBuffer<u16> {
        if let BuilderStorage::Latin1(bytes) = &self.storage {
            let mut code_units = CodeUnitBuffer::with_capacity((bytes.len() + additional).max(bytes.capacity()));
            extend_from_short_slice(&mut code_units, bytes);
            self.storage = BuilderStorage::Utf16(code_units);
        }
        match &mut self.storage {
            BuilderStorage::Utf16(code_units) => code_units,
            BuilderStorage::Latin1(_) => unreachable!("the storage was just widened"),
        }
    }

    pub fn append(&mut self, view: Utf16View<'_>) {
        self.append_short(view);
    }

    /// Like append(), but inline the copies when most inputs are short and the call overhead matters.
    #[inline(always)]
    pub(crate) fn append_short(&mut self, view: Utf16View<'_>) {
        match (&mut self.storage, view) {
            (BuilderStorage::Latin1(bytes), Utf16View::Ascii(units) | Utf16View::Latin1(units)) => {
                extend_from_short_slice(bytes, units);
            }
            (BuilderStorage::Utf16(code_units), Utf16View::Ascii(units) | Utf16View::Latin1(units)) => {
                extend_from_short_slice(code_units, units);
            }
            (_, Utf16View::Utf16(units)) => self.append_utf16(units),
        }
    }

    // NB: This is not inlined, so that appending text with one byte per code unit needs no stack frame.
    #[inline(never)]
    fn append_utf16(&mut self, units: &[u16]) {
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) if units.iter().all(|&unit| unit <= 0xff) => {
                for (target, &unit) in bytes.append_space(units.len()).iter_mut().zip(units) {
                    *target = unit as u8;
                }
            }
            BuilderStorage::Latin1(_) => self.utf16_code_units(units.len()).extend_from_slice(units),
            BuilderStorage::Utf16(code_units) => code_units.extend_from_slice(units),
        }
    }

    #[inline]
    pub fn append_ascii(&mut self, ascii: &str) {
        self.append_ascii_bytes(ascii.as_bytes());
    }

    #[inline]
    pub fn append_ascii_bytes(&mut self, ascii: &[u8]) {
        debug_assert!(ascii.is_ascii());
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) => extend_from_short_slice(bytes, ascii),
            BuilderStorage::Utf16(code_units) => extend_from_short_slice(code_units, ascii),
        }
    }

    pub fn append_repeated_ascii(&mut self, ascii: u8, count: usize) {
        debug_assert!(ascii.is_ascii());
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) => bytes.append_space(count).fill(ascii),
            BuilderStorage::Utf16(code_units) => code_units.append_space(count).fill(u16::from(ascii)),
        }
    }

    /// Append the separator, quoted property name and colon in one reservation
    /// on the common path. On failure the caller discards the partial output.
    pub(crate) fn try_append_json_key(&mut self, name: Utf16View<'_>, first: bool, limit: usize) -> Option<()> {
        #[inline(always)]
        fn key_space<T: Element + Copy + From<u8>>(output: &mut CodeUnitBuffer<T>, length: usize) -> &mut [T] {
            let [comma, open, text @ .., close, colon] = output.append_space(length + 4) else {
                unreachable!("the punctuation always fits")
            };
            *comma = T::from(b',');
            *open = T::from(b'"');
            *close = T::from(b'"');
            *colon = T::from(b':');
            text
        }

        #[inline(always)]
        fn append_bytes<T: Element + Copy + From<u8>>(
            output: &mut CodeUnitBuffer<T>,
            units: &[u8],
            remaining: usize,
            needs_escapes: bool,
        ) -> Option<()> {
            if needs_escapes {
                output.push(T::from(b','));
                append_json_bytes(output, units, remaining, true)?;
                output.push(T::from(b':'));
                return Some(());
            }
            let text = key_space(output, units.len());
            if units.len() <= 32 {
                copy_short_bytes(text, units);
            } else {
                copy_bytes(text, units);
            }
            Some(())
        }

        if !first {
            let remaining = limit.checked_sub(self.len() + name.length_in_code_units() + 4)?;
            match name {
                Utf16View::Ascii(units) | Utf16View::Latin1(units) => {
                    let needs_escapes = latin1_has_json_special_code_unit(units);
                    return match &mut self.storage {
                        BuilderStorage::Latin1(bytes) => append_bytes(bytes, units, remaining, needs_escapes),
                        BuilderStorage::Utf16(words) => append_bytes(words, units, remaining, needs_escapes),
                    };
                }
                Utf16View::Utf16(units) => {
                    if let BuilderStorage::Utf16(words) = &mut self.storage
                        && utf16_json_escape_position(units).is_none()
                    {
                        key_space(words, units.len()).copy_from_slice(units);
                        return Some(());
                    }
                }
            }
            self.append_ascii(",");
        }
        self.try_append_quoted_escaped_for_json(name, limit.checked_sub(1)?)?;
        self.append_ascii(":");
        Some(())
    }

    /// Mirrors AK::Utf16StringBuilder::append_quoted_escaped_for_json(): the string as a JSON string literal, which
    /// QuoteJSONString specifies.
    /// Returns None if the result would exceed limit. The caller must discard any partial output in that case.
    pub fn try_append_quoted_escaped_for_json(&mut self, string: Utf16View<'_>, limit: usize) -> Option<()> {
        // Account for the quotes and the unescaped content up front. Only escapes can need more room.
        let mut remaining = limit.checked_sub(self.len() + string.length_in_code_units() + 2)?;
        match string {
            Utf16View::Ascii(units) | Utf16View::Latin1(units) => {
                let needs_escapes = latin1_has_json_special_code_unit(units);
                match &mut self.storage {
                    BuilderStorage::Latin1(bytes) => append_json_bytes(bytes, units, remaining, needs_escapes)?,
                    BuilderStorage::Utf16(code_units) => {
                        append_json_bytes(code_units, units, remaining, needs_escapes)?;
                    }
                }
            }
            Utf16View::Utf16(mut units) => {
                match &mut self.storage {
                    BuilderStorage::Latin1(bytes) => bytes.push(b'"'),
                    BuilderStorage::Utf16(code_units) => {
                        code_units.reserve(units.len() + 2);
                        code_units.push(u16::from(b'"'));
                    }
                }
                while let Some(position) = utf16_json_escape_position(units) {
                    if position > 0 {
                        self.append_json_utf16_run(&units[..position]);
                    }
                    let unit = units[position];
                    if let Ok(byte) = u8::try_from(unit)
                        && JSON_ESCAPES[usize::from(byte)] >> 56 == 2
                    {
                        remaining = remaining.checked_sub(1)?;
                        let spelling = JSON_ESCAPES[usize::from(byte)].to_le_bytes();
                        self.append_json_escape([spelling[0], spelling[1]]);
                    } else {
                        remaining = remaining.checked_sub(5)?;
                        self.append_json_escape(json_unicode_escape(unit));
                    }
                    units = &units[position + 1..];
                }
                if !units.is_empty() {
                    self.append_json_utf16_run(units);
                }
                self.append_code_unit(u16::from(b'"'));
            }
        }
        Some(())
    }

    #[inline]
    fn append_json_utf16_run(&mut self, units: &[u16]) {
        match &mut self.storage {
            BuilderStorage::Latin1(_) => self.append_utf16(units),
            BuilderStorage::Utf16(code_units) => code_units.extend_from_slice(units),
        }
    }

    #[inline]
    fn append_json_escape<const N: usize>(&mut self, escape: [u8; N]) {
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) => bytes.extend_from_slice(&escape),
            BuilderStorage::Utf16(code_units) => code_units.extend_from_slice(&escape.map(u16::from)),
        }
    }

    pub fn append_utf8(&mut self, utf8: &str) {
        if utf8.is_ascii() {
            self.append_ascii(utf8);
            return;
        }
        if let BuilderStorage::Latin1(bytes) = &mut self.storage
            && utf8.chars().all(|code_point| u32::from(code_point) <= 0xff)
        {
            bytes.extend(utf8.chars().map(|code_point| code_point as u8));
            return;
        }
        self.utf16_code_units(utf8.len()).extend(utf8.encode_utf16());
    }

    pub fn append_code_unit(&mut self, code_unit: u16) {
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) if code_unit <= 0xff => bytes.push(code_unit as u8),
            _ => self.utf16_code_units(1).push(code_unit),
        }
    }

    /// Appends UTF16EncodeCodePoint(`code_point`), as AK::UnicodeUtils::code_point_to_utf16 encodes it.
    pub fn append_code_point(&mut self, code_point: u32) {
        assert!(code_point <= 0x10ffff);
        if code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT {
            self.append_code_unit(code_point as u16);
            return;
        }
        let (high_surrogate, low_surrogate) = encode_utf16_surrogate_pair(code_point);
        let code_units = self.utf16_code_units(2);
        code_units.push(high_surrogate);
        code_units.push(low_surrogate);
    }

    pub fn append_repeated(&mut self, view: Utf16View<'_>, count: usize) {
        if count == 0 {
            return;
        }
        self.append(view);
        self.append_copies_of_end(view.length_in_code_units(), count - 1);
    }

    /// Appends the last `length` code units `count` more times.
    pub fn append_copies_of_end(&mut self, length: usize, count: usize) {
        match &mut self.storage {
            BuilderStorage::Latin1(bytes) => bytes.append_copies_of_end(length, count),
            BuilderStorage::Utf16(code_units) => code_units.append_copies_of_end(length, count),
        }
    }

    pub fn to_utf16_string(&self) -> Utf16String {
        match &self.storage {
            BuilderStorage::Latin1(bytes) => Utf16String::from_latin1(bytes),
            BuilderStorage::Utf16(code_units) => Utf16String::from_utf16(code_units),
        }
    }
}

/// The UTF-16 counterpart of fmt::Display, mirroring AK::Formatter<T> as Utf16String::formatted() uses it: appends the
/// value as code units, so a string keeps the unpaired surrogates that formatting through UTF-8 would replace.
pub trait Utf16Display {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder);
}

/// Mirrors AK::Utf16String::formatted(): `format` with each `{}` replaced by the next of `arguments`.
pub fn utf16_formatted(format: &str, arguments: &[&dyn Utf16Display]) -> Utf16String {
    let mut builder = Utf16StringBuilder::new();
    let mut pieces = format.split("{}");
    builder.append_utf8(pieces.next().unwrap_or_default());
    let mut arguments = arguments.iter();
    for piece in pieces {
        let argument = arguments
            .next()
            .unwrap_or_else(|| panic!("\"{format}\" needs more arguments than it was given"));
        argument.fmt_utf16(&mut builder);
        builder.append_utf8(piece);
    }
    assert!(
        arguments.next().is_none(),
        "\"{format}\" was given more arguments than it needs"
    );
    builder.to_utf16_string()
}

impl<T: Utf16Display + ?Sized> Utf16Display for &T {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        (**self).fmt_utf16(builder);
    }
}

impl Utf16Display for str {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append_utf8(self);
    }
}

impl Utf16Display for String {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append_utf8(self);
    }
}

impl Utf16Display for Utf16View<'_> {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append(*self);
    }
}

impl Utf16Display for Utf16String {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append(Utf16View::of_string(self));
    }
}

impl Utf16Display for Utf16FlyString {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append(Utf16View::of_fly_string(self));
    }
}

macro_rules! impl_utf16_display_through_display {
    ($($type:ty),*) => {
        $(
            impl Utf16Display for $type {
                fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
                    builder.append_utf8(&self.to_string());
                }
            }
        )*
    };
}

impl_utf16_display_through_display!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64, bool, char);

impl PartialEq for Utf16View<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Ascii(left) | Self::Latin1(left), Self::Ascii(right) | Self::Latin1(right)) => left == right,
            (Self::Utf16(left), Self::Utf16(right)) => left == right,
            (Self::Ascii(bytes) | Self::Latin1(bytes), Self::Utf16(units))
            | (Self::Utf16(units), Self::Ascii(bytes) | Self::Latin1(bytes)) => {
                bytes.len() == units.len() && bytes.iter().zip(*units).all(|(&byte, &unit)| u16::from(byte) == unit)
            }
        }
    }
}

impl Eq for Utf16View<'_> {}

impl Hash for Utf16View<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Ascii(bytes) | Self::Latin1(bytes) => ak::hash_code_units(bytes, state),
            Self::Utf16(units) => ak::hash_code_units(units, state),
        }
    }
}

impl<'a> From<&'a [u16]> for Utf16View<'a> {
    fn from(units: &'a [u16]) -> Self {
        Self::Utf16(units)
    }
}

impl<'a> From<&'a Vec<u16>> for Utf16View<'a> {
    fn from(units: &'a Vec<u16>) -> Self {
        Self::Utf16(units)
    }
}

impl<'a> From<&Utf16View<'a>> for Utf16View<'a> {
    fn from(view: &Utf16View<'a>) -> Self {
        *view
    }
}

impl PartialEq<&[u16]> for Utf16View<'_> {
    fn eq(&self, other: &&[u16]) -> bool {
        self.code_units().eq(other.iter().copied())
    }
}

impl PartialEq<str> for Utf16View<'_> {
    fn eq(&self, other: &str) -> bool {
        self.code_units().eq(other.encode_utf16())
    }
}

impl PartialEq<&str> for Utf16View<'_> {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

/// The code units of a Utf16View, widened to u16.
#[derive(Clone)]
pub enum CodeUnits<'a> {
    Ascii(core::slice::Iter<'a, u8>),
    Utf16(core::slice::Iter<'a, u16>),
}

impl Iterator for CodeUnits<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::Ascii(units) => units.next().map(|&code_unit| u16::from(code_unit)),
            Self::Utf16(units) => units.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Ascii(units) => units.size_hint(),
            Self::Utf16(units) => units.size_hint(),
        }
    }
}

impl ExactSizeIterator for CodeUnits<'_> {}

fn ascii_as_str(units: &[u8]) -> &str {
    assert!(units.is_ascii(), "ASCII storage holds ASCII");
    // SAFETY: ASCII is UTF-8, and checking for it is cheaper than validating UTF-8 in general.
    unsafe { core::str::from_utf8_unchecked(units) }
}

/// Mirrors utf16_string_external_memory_size() of LibJS/Runtime/ExternalMemory.h: the bytes of a string's storage
/// outside its one-word representation, which a short string does not have.
pub fn utf16_string_external_memory_size(string: &Utf16String) -> usize {
    if string.raw_identity() & ak::SHORT_STRING_FLAG != 0 {
        return 0;
    }
    match string.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len(),
        Utf16StringUnits::Utf16(units) => size_of_val(units),
    }
}

/// The concatenation of two strings with short ASCII storage if it is short as well, which AK keeps in one word: the
/// byte count in the tag byte and the bytes after it. The new word is made from the two words directly.
pub fn concatenate_short_ascii_strings(lhs: &Utf16String, rhs: &Utf16String) -> Option<Utf16String> {
    assert!(has_short_ascii_storage(lhs) && has_short_ascii_storage(rhs));
    let byte_count_of = |raw: usize| (raw & 0xff) >> ak::SHORT_STRING_BYTE_COUNT_SHIFT;
    let (lhs_raw, rhs_raw) = (lhs.raw_identity(), rhs.raw_identity());
    let (lhs_byte_count, rhs_byte_count) = (byte_count_of(lhs_raw), byte_count_of(rhs_raw));
    let byte_count = lhs_byte_count + rhs_byte_count;
    if byte_count > MAX_SHORT_STRING_BYTE_COUNT {
        return None;
    }

    // The tag is the lowest byte of the word on the little-endian targets the runtime builds for.
    const _: () = assert!(cfg!(target_endian = "little"));
    let bytes_of = |raw: usize, byte_count: usize| (raw >> 8) & ((1usize << (8 * byte_count)) - 1);
    let bytes = bytes_of(lhs_raw, lhs_byte_count) | (bytes_of(rhs_raw, rhs_byte_count) << (8 * lhs_byte_count));
    let raw = (bytes << 8) | (byte_count << ak::SHORT_STRING_BYTE_COUNT_SHIFT) | ak::SHORT_STRING_FLAG;
    // SAFETY: The word is AK's short string of the bytes of both strings, and a short string owns nothing.
    Some(unsafe { Utf16String::from_raw_owned(raw) })
}

/// Mirrors AK::Utf16String::has_short_ascii_storage.
pub fn has_short_ascii_storage(string: &Utf16String) -> bool {
    ak::has_short_ascii_storage(string.raw_identity())
}

/// Mirrors AK::Utf16String::has_fly_string_storage: whether the string is stored as a fly string already, either
/// inline or in storage interned in AK's fly string table.
pub fn has_fly_string_storage(string: &Utf16String) -> bool {
    // NB: A string without a pointer to its data is a short string or a static string, and both are fly strings.
    if string.raw_identity() & ak::SHORT_STRING_FLAG != 0 {
        return true;
    }
    // SAFETY: A string without short storage is the address of its live data, which starts with this header.
    let header = unsafe { &*core::ptr::with_exposed_provenance::<ak::Utf16StringDataHeader>(string.raw_identity()) };
    header.flags.load(Ordering::Acquire) & IS_FLY_STRING_FLAG != 0
}

/// Mirrors AK::Utf16String::to_well_formed(): the string with every unpaired surrogate replaced by U+FFFD.
pub fn to_well_formed(string: &Utf16String) -> Utf16String {
    match string.as_units() {
        Utf16StringUnits::Utf16(units) if !ak::validate_utf16(units) => Utf16String::well_formed_from_utf16(units),
        _ => string.clone(),
    }
}

/// Mirrors the AK::Utf16FlyString constructor from a Utf16String: the string's own storage becomes the fly string if
/// no equal fly string exists yet.
pub fn to_utf16_fly_string(string: &Utf16String) -> Utf16FlyString {
    if has_fly_string_storage(string) {
        // SAFETY: The string is live while the reference is added, and that reference moves to the fly string, which
        // can own the storage since it is a fly string's already.
        return unsafe {
            ak::reference_utf16_string(string.raw_identity());
            Utf16FlyString::from_raw_owned(string.raw_identity())
        };
    }
    Utf16FlyString::from_utf16_string(string)
}

/// Concatenates views into a new string, with one byte per code unit when every code unit fits in one.
pub fn concatenate(views: &[Utf16View<'_>]) -> Utf16String {
    Utf16String::from_units_concatenation(views.iter().map(|view| view.as_units()))
}

/// Decodes UTF-8 into UTF-16 code units the way AK's Utf16String::from_utf8() accepts it: a lone surrogate encoded as
/// a three-byte sequence (WTF-8) becomes that surrogate code unit. Returns None if `bytes` is not valid otherwise.
pub fn utf16_from_wtf8(bytes: &[u8]) -> Option<Vec<u16>> {
    // OPTIMIZATION: Source code is mostly ASCII, whose bytes widen to their code units without decoding.
    fn extend_with_utf16(code_units: &mut Vec<u16>, text: &str) {
        let ascii_length = if text.is_ascii() {
            text.len()
        } else {
            text.bytes().position(|byte| !byte.is_ascii()).unwrap_or(text.len())
        };
        code_units.extend(text.as_bytes()[..ascii_length].iter().map(|&byte| u16::from(byte)));
        code_units.extend(text[ascii_length..].encode_utf16());
    }

    let mut code_units = Vec::with_capacity(bytes.len());
    let mut remaining = bytes;
    loop {
        match core::str::from_utf8(remaining) {
            Ok(text) => {
                extend_with_utf16(&mut code_units, text);
                return Some(code_units);
            }
            Err(error) => {
                let (valid, rest) = remaining.split_at(error.valid_up_to());
                // SAFETY: from_utf8 validated this prefix.
                extend_with_utf16(&mut code_units, unsafe { core::str::from_utf8_unchecked(valid) });
                let [0xED, second @ 0xA0..=0xBF, third @ 0x80..=0xBF, ..] = *rest else {
                    return None;
                };
                code_units.push(0xD000 | (u16::from(second & 0x3F) << 6) | u16::from(third & 0x3F));
                remaining = &rest[3..];
            }
        }
    }
}

/// Decodes UTF-8 for display as AK's String::from_utf8_with_replacement_character() does: without a leading byte
/// order mark, and with invalid sequences replaced.
pub fn string_from_utf8_with_replacement_character(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_scans_latin1_in_byte_order() {
        for byte in [0x00, 0x1f, 0x20, 0x22, 0x5c, 0x7f, 0x80, 0xff] {
            for length in 1..=129 {
                for index in 0..length {
                    let mut buffer = [0xe9; 129];
                    buffer[index] = byte;
                    let units = &buffer[..length];
                    let special = matches!(byte, 0x00..=0x1f | 0x22 | 0x5c);
                    assert_eq!(
                        latin1_json_special_code_unit_position(units),
                        if special { index } else { length }
                    );
                    assert_eq!(latin1_has_json_special_code_unit(units), special);
                }
            }
        }
    }

    #[test]
    fn json_scans_utf16_in_code_unit_order() {
        for unit in [
            0x00, 0x1f, 0x20, 0x22, 0x5c, 0x122, 0xd7ff, 0xd800, 0xdfff, 0xe000, 0xffff,
        ] {
            for len in 1..=97 {
                for index in 0..len {
                    let mut buffer = [0x100; 97];
                    buffer[index] = unit;
                    let units = &buffer[..len];
                    let special = matches!(unit, 0x00..=0x1f | 0x22 | 0x5c);
                    let surrogate = (0xd800..=0xdfff).contains(&unit);
                    assert_eq!(
                        utf16_json_special_code_unit_position::<false>(units),
                        special.then_some(index)
                    );
                    assert_eq!(
                        utf16_json_special_code_unit_position::<true>(units),
                        (special || surrogate).then_some(index)
                    );
                }
            }
        }
        let units = [0x100, 0xd800, 0x100, 0x22, 0x5c, 0x100, 0x100, 0x00];
        assert_eq!(utf16_json_special_code_unit_position::<false>(&units), Some(3));
        assert_eq!(utf16_json_special_code_unit_position::<true>(&units), Some(1));
    }

    #[test]
    fn json_preserves_surrogate_pairs_across_blocks() {
        for start in 0..=65 {
            for length in 1..=35 {
                let mut units = vec![0x100; start];
                for _ in 0..length {
                    units.extend_from_slice(&[0xdbff, 0xdc00]);
                }
                let end = units.len();
                assert_eq!(utf16_json_escape_position(&units), None);
                for unit in [0x00, 0x1f, 0x22, 0x5c, 0xd800, 0xdfff] {
                    units.push(unit);
                    units.extend_from_slice(&[0xdbff, 0xdc00]);
                    assert_eq!(utf16_json_escape_position(&units), Some(end));
                    units.truncate(end);
                }
            }
        }
    }

    #[test]
    fn equal_strings_have_the_same_hash_in_every_storage_width() {
        use core::hash::BuildHasher;

        let hasher = foldhash::fast::FixedState::default();
        for bytes in [b"0123456789abcdefghijk".as_slice(), b"\0caf\xe9\0\xff123456789012345"] {
            let wide: Vec<_> = bytes.iter().copied().map(u16::from).collect();
            for length in 0..=bytes.len() {
                let bytes = &bytes[..length];
                let hash = hasher.hash_one(Utf16View::Utf16(&wide[..length]));
                assert_eq!(hasher.hash_one(Utf16View::Latin1(bytes)), hash);
                if bytes.is_ascii() {
                    assert_eq!(hasher.hash_one(Utf16View::Ascii(bytes)), hash);
                }
            }
        }
    }

    #[test]
    fn short_latin1_appends_preserve_bytes_in_both_encodings() {
        let bytes: Vec<u8> = (0..=255).collect();
        let mut narrow = CodeUnitBuffer::with_capacity(1);
        let mut wide = CodeUnitBuffer::with_capacity(1);
        narrow.push(0xffu8);
        wide.push(0x100u16);
        for length in 0..=bytes.len() {
            let source = &bytes[..length];
            extend_from_short_slice(&mut narrow, source);
            extend_from_short_slice(&mut wide, source);
            assert_eq!(&narrow[1..], source);
            assert!(wide[1..].iter().copied().eq(source.iter().copied().map(u16::from)));
            assert_eq!(narrow[0], 0xff);
            assert_eq!(wide[0], 0x100);
            narrow.truncate(1);
            wide.truncate(1);
        }
    }

    #[test]
    fn initialized_space_is_not_part_of_the_built_string() {
        let count = CodeUnitBuffer::<u8>::INITIALIZATION_CHUNK * 2 + 11;
        for mut builder in [
            Utf16StringBuilder::with_capacity(count),
            Utf16StringBuilder::with_utf16_capacity(count),
        ] {
            assert!(builder.is_empty());
            builder.append_repeated_ascii(b'x', count);
            assert_eq!(builder.len(), count);
            builder.truncate(count - 1);
            builder.append_code_unit(0x2603);
            builder.append_ascii("z");
            assert_eq!(builder.len(), count + 1);
            let mut expected = vec![u16::from(b'x'); count - 1];
            expected.extend([0x2603, u16::from(b'z')]);
            assert!(builder.as_view() == Utf16View::Utf16(&expected));
            builder.truncate(0);
            builder.append_ascii("ok");
            assert!(builder.as_view() == "ok");
        }
    }

    #[test]
    fn widening_and_reusing_a_string_builder_preserves_code_units() {
        let mut builder = Utf16StringBuilder::with_capacity(2);
        builder.append(Utf16View::Latin1(&[0, 0xff]));
        assert!(matches!(builder.storage, BuilderStorage::Latin1(_)));
        builder.append_code_point(0x1f642);
        builder.append_ascii("temporary");
        builder.truncate(4);
        builder.append(Utf16View::Latin1(&[0x80]));
        let BuilderStorage::Utf16(units) = &builder.storage else {
            panic!("a supplementary character requires UTF-16");
        };
        assert_eq!(units.as_slice(), &[0, 0xff, 0xd83d, 0xde42, 0x80]);
    }

    #[test]
    fn quoting_latin1_preserves_high_bytes_next_to_escapes() {
        let bytes = b"\xff\xe9\x80\xfe\xf0\xe8\xba\xab\xff\n\xff\"\x80\\\xe9";
        let expected = b"\"\xff\xe9\x80\xfe\xf0\xe8\xba\xab\xff\\n\xff\\\"\x80\\\\\xe9\"";
        for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(32)] {
            let string = Utf16View::Latin1(bytes);
            assert!(
                builder
                    .try_append_quoted_escaped_for_json(string, expected.len() - 1)
                    .is_none()
            );
            builder.truncate(0);
            assert!(
                builder
                    .try_append_quoted_escaped_for_json(string, expected.len())
                    .is_some()
            );
            match &builder.storage {
                BuilderStorage::Latin1(units) => assert_eq!(units.as_slice(), expected),
                BuilderStorage::Utf16(units) => {
                    assert!(units.iter().copied().eq(expected.iter().copied().map(u16::from)))
                }
            }
        }
    }

    #[test]
    fn quoted_json_length_includes_prefix_quotes_and_escapes() {
        for (string, length) in [
            (Utf16View::Ascii(b"abc"), 6),
            (Utf16View::Ascii(b"\"\n\\"), 9),
            (Utf16View::Latin1(b"\xff\0"), 10),
            (Utf16View::Utf16(&[0xd800, 0xdc00]), 5),
            (Utf16View::Utf16(&[0xd800, 0x100]), 10),
        ] {
            let mut builder = Utf16StringBuilder::new();
            builder.append_ascii("[");
            assert!(builder.try_append_quoted_escaped_for_json(string, length - 1).is_none());
            builder.truncate(1);
            assert!(builder.try_append_quoted_escaped_for_json(string, length).is_some());
            assert_eq!(builder.len(), length);

            // A key also has a colon, and all but the first have a comma.
            for first in [true, false] {
                let key_length = length + 1 + usize::from(!first);
                for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(1)] {
                    builder.append_ascii("{");
                    assert!(builder.try_append_json_key(string, first, key_length - 1).is_none());
                    builder.truncate(1);
                    assert!(builder.try_append_json_key(string, first, key_length).is_some());
                    assert_eq!(builder.len(), key_length);
                }
            }
        }
    }
}
