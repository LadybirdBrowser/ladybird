/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! JavaScript operations and formatting on AK strings and borrowed UTF-16 views.

use core::hash::{Hash, Hasher};
use core::mem::MaybeUninit;
use liballocator::Vector;

pub use ak::Utf16StringBuilder;
use ak::character_types::is_unicode_surrogate;
use ak::unicode_utils::{is_utf16_high_surrogate, is_utf16_low_surrogate};
use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};

/// The longest string AK stores inline in its one-word representation, as ASCII.
pub const MAX_SHORT_STRING_BYTE_COUNT: usize = size_of::<usize>() - 1;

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
    pub fn as_ak_view(self) -> ak::Utf16View<'a> {
        self.as_units().into()
    }

    #[inline]
    pub fn contains_code_unit(self, target: u16) -> bool {
        self.as_ak_view().find_code_unit(target).is_some()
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
            Self::Latin1(units) => ak::is_ascii(units),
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
                let mut widened = [MaybeUninit::uninit(); STACK_CAPACITY];
                let length = ak::convert_latin1_to_utf16(units, &mut widened);
                // SAFETY: The conversion initialized the entire prefix.
                callback(unsafe { widened[..length].assume_init_ref() })
            }
            Self::Ascii(_) | Self::Latin1(_) => callback(&self.as_ak_view().to_utf16()),
        }
    }

    pub fn append_to(self, code_units: &mut Vector<u16>) {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => {
                code_units.reserve(units.len());
                let written = ak::convert_latin1_to_utf16(units, code_units.spare_capacity_mut());
                // SAFETY: The conversion initialized this many new units.
                unsafe { code_units.set_len(code_units.len() + written) };
            }
            Self::Utf16(units) => code_units.extend_from_slice(units),
        }
    }

    pub fn to_utf16_string(self) -> Utf16String {
        match self {
            Self::Ascii(units) => Utf16String::from_ascii(units),
            Self::Latin1(units) => Utf16String::from_latin1(units),
            Self::Utf16(units) => Utf16String::from_utf16(units),
        }
    }

    #[inline]
    pub fn to_utf16_fly_string(self) -> Utf16FlyString {
        self.as_ak_view().into()
    }

    /// Converts to UTF-8, replacing unpaired surrogates with U+FFFD.
    #[inline]
    pub fn to_utf8(self) -> String {
        match self {
            Self::Ascii(bytes) => ascii_as_str(bytes).to_owned(),
            _ => self.as_ak_view().to_utf8(),
        }
    }

    #[inline]
    pub fn to_utf8_if_well_formed(self) -> Option<String> {
        self.as_ak_view().to_utf8_if_well_formed()
    }

    /// Preserves unpaired surrogates as their own three-byte sequences.
    #[inline]
    pub fn append_as_wtf8_to(self, output: &mut Vec<u8>) {
        match self {
            Self::Ascii(bytes) => output.extend_from_slice(bytes),
            _ => self.as_ak_view().append_as_wtf8_to(output),
        }
    }

    #[inline]
    pub fn to_wtf8(self) -> Vec<u8> {
        match self {
            Self::Ascii(bytes) => bytes.to_vec(),
            _ => self.as_ak_view().to_wtf8(),
        }
    }

    /// Mirrors AK::Utf16View::is_code_unit_less_than: compares the code units in order, and a proper prefix is less.
    pub fn is_code_unit_less_than(self, other: Utf16View<'_>) -> bool {
        self.as_ak_view() < other.as_ak_view()
    }

    pub fn starts_with(self, prefix: Utf16View<'_>) -> bool {
        self.as_ak_view().starts_with(prefix.as_ak_view())
    }

    /// Mirrors AK::Utf16View::equals_ignoring_ascii_case: equal code units once ASCII letters are lowercased.
    pub fn equals_ignoring_ascii_case(self, other: Utf16View<'_>) -> bool {
        self.as_ak_view().equals_ignoring_ascii_case(other.as_ak_view())
    }

    pub fn ends_with_code_unit(self, code_unit: u16) -> bool {
        !self.is_empty() && self.code_unit_at(self.length_in_code_units() - 1) == code_unit
    }

    /// Mirrors AK::Utf16View::find_code_unit_offset(Utf16View const&, size_t): the first offset at or after
    /// `start_offset` where `needle` occurs, which an empty needle does at `start_offset` itself unless that is past
    /// the end.
    #[inline]
    pub fn find_code_unit_offset(self, needle: Utf16View<'_>, start_offset: usize) -> Option<usize> {
        let remaining = self.length_in_code_units().checked_sub(start_offset)?;
        self.substring_view(start_offset, remaining)
            .as_ak_view()
            .find(needle.as_ak_view())
            .map(|offset| start_offset + offset)
    }

    /// Mirrors AK::Utf16View::validate(): whether the code units are well-formed UTF-16, without unpaired surrogates.
    pub fn validate(self) -> bool {
        match self {
            Self::Ascii(_) | Self::Latin1(_) => true,
            Self::Utf16(units) => ak::validate_utf16(units),
        }
    }

    #[inline]
    pub(crate) fn trim_js_whitespace_range(self, mode: TrimMode) -> core::ops::Range<usize> {
        let view = self.as_ak_view();
        let mut start = 0;
        let mut end = view.len();
        if end != 0 && mode != TrimMode::Right && is_js_whitespace(self.code_unit_at(0)) {
            start = view.position(|unit| !is_js_whitespace(unit)).unwrap_or(end);
        }
        if start != end && mode != TrimMode::Left && is_js_whitespace(self.code_unit_at(end - 1)) {
            end = view
                .rposition(|unit| !is_js_whitespace(unit))
                .map_or(0, |offset| offset + 1);
        }
        start..end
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
    #[inline]
    pub fn as_array_index(self) -> Option<u32> {
        #[inline]
        fn parse<T: Copy + Into<u32>>(units: &[T]) -> Option<u32> {
            // At most ten decimal digits fit the index range. Accumulate in
            // u64 so only the finished value needs an overflow check.
            let (first, rest) = units.split_first()?;
            let first = (*first).into().wrapping_sub(u32::from(b'0'));
            if first > 9 || units.len() > 10 || (first == 0 && !rest.is_empty()) {
                return None;
            }
            let mut index = u64::from(first);
            for &unit in rest {
                let digit = unit.into().wrapping_sub(u32::from(b'0'));
                if digit > 9 {
                    return None;
                }
                index = index * 10 + u64::from(digit);
            }
            (index < u64::from(u32::MAX)).then_some(index as u32)
        }
        match self {
            Self::Ascii(bytes) | Self::Latin1(bytes) => parse(bytes),
            Self::Utf16(units) => parse(units),
        }
    }
}

/// The WhiteSpace and LineTerminator code points in ECMAScript.
#[inline]
fn is_js_whitespace(unit: u16) -> bool {
    // Keep comparisons independent for SIMD. U+0020 and U+00A0 differ by one bit.
    (unit.wrapping_sub(0x09) <= 4)
        | (unit & !0x80 == 0x20)
        | (unit == 0x1680)
        | (unit.wrapping_sub(0x2000) <= 10)
        | (unit & !1 == 0x2028)
        | (unit == 0x202f)
        | (unit == 0x205f)
        | (unit == 0x3000)
        | (unit == 0xfeff)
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
fn append_escaped_latin1(output: &mut Utf16StringBuilder, units: &[u8], mut remaining: usize) -> Option<()> {
    let mut buffer = [0u8; JSON_BLOCK_SIZE * 6 + 2];
    for chunk in units.chunks(JSON_BLOCK_SIZE) {
        if let Some(block) = chunk.first_chunk()
            && first_json_special_byte(block).is_none()
        {
            output.append_latin1(block);
            continue;
        }
        let mut length = 0;
        for &byte in chunk {
            let spelling = JSON_ESCAPES[usize::from(byte)];
            buffer[length..length + 8].copy_from_slice(&spelling.to_le_bytes());
            length += (spelling >> 56) as usize;
        }
        remaining = remaining.checked_sub(length - chunk.len())?;
        output.append_latin1(&buffer[..length]);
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

/// The most code units a string can have. Unicode libraries measure text with a signed 32-bit integer, and this leaves
/// room to join two strings of this length before such a measure overflows.
pub const MAX_STRING_LENGTH: usize = (1 << 30) - 2;

impl<'a> From<Utf16View<'a>> for ak::Utf16View<'a> {
    #[inline]
    fn from(view: Utf16View<'a>) -> Self {
        view.as_ak_view()
    }
}

/// Reserve the separator, quoted property name and colon together.
/// On failure the caller discards the partial output.
pub(crate) fn try_append_json_key(
    builder: &mut Utf16StringBuilder,
    name: Utf16View<'_>,
    first: bool,
    limit: usize,
) -> Option<()> {
    let required = name.length_in_code_units() + 3 + usize::from(!first);
    limit.checked_sub(builder.len())?.checked_sub(required)?;
    builder.reserve(required);
    if !first {
        builder.append_code_unit(u16::from(b','));
    }
    try_append_quoted_escaped_for_json(builder, name, limit - 1)?;
    builder.append_code_unit(u16::from(b':'));
    Some(())
}

/// Append a JSON string literal as specified by QuoteJSONString. The caller
/// must discard any partial output if it would exceed the limit.
pub(crate) fn try_append_quoted_escaped_for_json(
    builder: &mut Utf16StringBuilder,
    string: Utf16View<'_>,
    limit: usize,
) -> Option<()> {
    // Account for the quotes and the unescaped content up front. Only escapes can need more room.
    let required = string.length_in_code_units() + 2;
    let mut remaining = limit.checked_sub(builder.len())?.checked_sub(required)?;
    builder.reserve(required);
    builder.append_code_unit(u16::from(b'"'));
    match string {
        Utf16View::Ascii(units) | Utf16View::Latin1(units) => {
            if latin1_has_json_special_code_unit(units) {
                append_escaped_latin1(builder, units, remaining)?;
            } else {
                builder.append_latin1(units);
            }
        }
        Utf16View::Utf16(mut units) => {
            while let Some(position) = utf16_json_escape_position(units) {
                if position > 0 {
                    builder.append_utf16(&units[..position]);
                }
                let unit = units[position];
                if let Ok(byte) = u8::try_from(unit)
                    && JSON_ESCAPES[usize::from(byte)] >> 56 == 2
                {
                    remaining = remaining.checked_sub(1)?;
                    let spelling = JSON_ESCAPES[usize::from(byte)].to_le_bytes();
                    builder.append_ascii_bytes(&spelling[..2]);
                } else {
                    remaining = remaining.checked_sub(5)?;
                    builder.append_ascii_bytes(&json_unicode_escape(unit));
                }
                units = &units[position + 1..];
            }
            if !units.is_empty() {
                builder.append_utf16(units);
            }
        }
    }
    builder.append_code_unit(u16::from(b'"'));
    Some(())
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
    builder.into_utf16_string()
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
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_ak_view() == other.as_ak_view()
    }
}

impl Eq for Utf16View<'_> {}

impl Hash for Utf16View<'_> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_ak_view().hash(state);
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
        self.as_ak_view() == ak::Utf16View::Utf16(other)
    }
}

impl PartialEq<str> for Utf16View<'_> {
    fn eq(&self, other: &str) -> bool {
        self.as_ak_view() == other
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
    assert!(ak::is_ascii(units), "ASCII storage holds ASCII");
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

#[inline]
pub fn has_fly_string_storage(string: &Utf16String) -> bool {
    string.has_fly_string_storage()
}

/// Mirrors AK::Utf16String::to_well_formed(): the string with every unpaired surrogate replaced by U+FFFD.
pub fn to_well_formed(string: &Utf16String) -> Utf16String {
    ak::Utf16View::from(string.as_units())
        .replace_unpaired_surrogates()
        .unwrap_or_else(|| string.clone())
}

#[inline]
pub fn to_utf16_fly_string(string: &Utf16String) -> Utf16FlyString {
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
        let ascii_length = if ak::is_ascii(text.as_bytes()) {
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
    fn javascript_whitespace_includes_line_terminators_and_bom() {
        const WHITESPACE: [u16; 25] = [
            0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x0020, 0x00A0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003, 0x2004,
            0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF,
        ];
        for unit in 0..=u16::MAX {
            assert_eq!(is_js_whitespace(unit), WHITESPACE.contains(&unit), "{unit:#x}");
        }
        let mut units = WHITESPACE.repeat(4);
        units.extend([0x0085, 0xd800, 0x200b]);
        units.extend(WHITESPACE.repeat(3));
        let view = Utf16View::Utf16(&units);
        assert_eq!(view.trim_js_whitespace_range(TrimMode::Both), 100..103);
        assert_eq!(view.trim_js_whitespace_range(TrimMode::Left), 100..178);
        assert_eq!(view.trim_js_whitespace_range(TrimMode::Right), 0..103);

        for length in 0..=129 {
            for view in [
                Utf16View::Ascii(&[b' '; 129][..length]),
                Utf16View::Latin1(&[0xa0; 129][..length]),
                Utf16View::Utf16(&[0x2029; 129][..length]),
            ] {
                assert_eq!(view.trim_js_whitespace_range(TrimMode::Both), length..length);
                assert_eq!(view.trim_js_whitespace_range(TrimMode::Left), length..length);
                assert_eq!(view.trim_js_whitespace_range(TrimMode::Right), 0..0);
            }
        }
    }

    #[test]
    fn array_indices_must_be_canonical_and_below_u32_max() {
        for (text, expected) in [
            ("", None),
            ("0", Some(0)),
            ("00", None),
            ("01", None),
            ("1", Some(1)),
            ("-1", None),
            ("+3", None),
            ("123x", None),
            ("4294967294", Some(u32::MAX - 1)),
            ("4294967295", None),
            ("4294967296", None),
            ("9999999999", None),
            ("10000000000", None),
        ] {
            let units: Vec<_> = text.encode_utf16().collect();
            for view in [
                Utf16View::Ascii(text.as_bytes()),
                Utf16View::Latin1(text.as_bytes()),
                Utf16View::Utf16(&units),
            ] {
                assert_eq!(view.as_array_index(), expected, "{text}");
            }
        }
        assert_eq!(Utf16View::Utf16(&[0x131]).as_array_index(), None);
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
        let mut narrow = Utf16StringBuilder::new();
        narrow.append_code_unit(0xff);
        let mut wide = Vector::from([0x100u16]);
        for length in 0..=bytes.len() {
            let source = &bytes[..length];
            let view = Utf16View::Latin1(source);
            narrow.append(view);
            view.append_to(&mut wide);
            assert_eq!(narrow.as_view().slice(1..narrow.len()), view.as_ak_view());
            assert!(wide[1..].iter().copied().eq(source.iter().copied().map(u16::from)));
            view.with_utf16_code_units(|units| assert_eq!(units, &wide[1..]));
            assert_eq!(wide[0], 0x100);
            narrow.truncate(1);
            wide.truncate(1);
        }
    }

    #[test]
    fn initialized_space_is_not_part_of_the_built_string() {
        let count = 32 * 1024 + 11;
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
            assert_eq!(builder.as_view(), ak::Utf16View::Utf16(&expected));
            builder.truncate(0);
            builder.append_ascii("ok");
            assert_eq!(builder.as_view(), "ok");
        }
    }

    #[test]
    fn widening_and_reusing_a_string_builder_preserves_code_units() {
        let mut builder = Utf16StringBuilder::with_capacity(2);
        builder.append(Utf16View::Latin1(&[0, 0xff]));
        assert!(matches!(builder.as_view(), ak::Utf16View::Latin1(_)));
        builder.append_code_point(0x1f642);
        builder.append_ascii("temporary");
        builder.truncate(4);
        builder.append(Utf16View::Latin1(&[0x80]));
        let ak::Utf16View::Utf16(units) = builder.as_view() else {
            panic!("a supplementary character requires UTF-16");
        };
        assert_eq!(units, &[0, 0xff, 0xd83d, 0xde42, 0x80]);
    }

    #[test]
    fn quoting_latin1_preserves_high_bytes_next_to_escapes() {
        let bytes = b"\xff\xe9\x80\xfe\xf0\xe8\xba\xab\xff\n\xff\"\x80\\\xe9";
        let expected = b"\"\xff\xe9\x80\xfe\xf0\xe8\xba\xab\xff\\n\xff\\\"\x80\\\\\xe9\"";
        for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(32)] {
            let string = Utf16View::Latin1(bytes);
            assert!(try_append_quoted_escaped_for_json(&mut builder, string, expected.len() - 1).is_none());
            builder.truncate(0);
            assert!(try_append_quoted_escaped_for_json(&mut builder, string, expected.len()).is_some());
            match builder.as_view() {
                ak::Utf16View::Latin1(units) => assert_eq!(units, expected),
                ak::Utf16View::Utf16(units) => {
                    assert!(units.iter().copied().eq(expected.iter().copied().map(u16::from)))
                }
            }
        }
    }

    #[test]
    fn quoting_surrogates_and_escapes_across_blocks() {
        for count in [0, 1, 15, 29, 30, 31, 32, 63, 64, 247, 255, 511] {
            let mut input = vec![0x3001; count];
            input.extend([0xd800, 0xd801, 0xdc00, 0xdfff]);
            input.extend([0x22, 0, 0x5c, 0x1f, 0x0d].repeat(90));
            input.extend([0x20; 512]);
            input.extend([0xd800, 0xdc00, 0xd800]);

            let mut expected = vec![0x22];
            expected.extend_from_slice(&input[..count]);
            expected.extend(r"\ud800".encode_utf16());
            expected.extend([0xd801, 0xdc00]);
            expected.extend(r"\udfff".encode_utf16());
            expected.extend(r#"\"\u0000\\\u001f\r"#.repeat(90).encode_utf16());
            expected.extend([0x20; 512]);
            expected.extend([0xd800, 0xdc00]);
            expected.extend(r#"\ud800""#.encode_utf16());

            let mut builder = Utf16StringBuilder::new();
            let text = Utf16View::Utf16(&input);
            assert!(try_append_quoted_escaped_for_json(&mut builder, text, expected.len() - 1).is_none());
            builder.truncate(0);
            try_append_quoted_escaped_for_json(&mut builder, text, expected.len()).unwrap();
            assert_eq!(builder.as_view(), ak::Utf16View::Utf16(&expected));
        }
    }

    #[test]
    fn quoting_long_latin1_preserves_bytes_and_checks_the_limit() {
        let input = b"\xff\n\"\\\0".repeat(220);
        let escaped = b"\xff\\n\\\"\\\\\\u0000".repeat(220);
        let mut builder = Utf16StringBuilder::new();
        let text = Utf16View::Latin1(&input);
        assert!(try_append_quoted_escaped_for_json(&mut builder, text, escaped.len() + 1).is_none());
        builder.truncate(0);
        try_append_quoted_escaped_for_json(&mut builder, text, escaped.len() + 2).unwrap();
        assert_eq!(
            builder.as_view().slice(1..builder.len() - 1),
            ak::Utf16View::Latin1(&escaped)
        );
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
            assert!(try_append_quoted_escaped_for_json(&mut builder, string, length - 1).is_none());
            builder.truncate(1);
            assert!(try_append_quoted_escaped_for_json(&mut builder, string, length).is_some());
            assert_eq!(builder.len(), length);

            // A key also has a colon, and all but the first have a comma.
            for first in [true, false] {
                let key_length = length + 1 + usize::from(!first);
                for mut builder in [Utf16StringBuilder::new(), Utf16StringBuilder::with_utf16_capacity(1)] {
                    builder.append_ascii("{");
                    assert!(try_append_json_key(&mut builder, string, first, key_length - 1).is_none());
                    builder.truncate(1);
                    assert!(try_append_json_key(&mut builder, string, first, key_length).is_some());
                    assert_eq!(builder.len(), key_length);
                }
            }
        }
    }
}
