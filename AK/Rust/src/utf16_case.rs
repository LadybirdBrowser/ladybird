/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::utf16_view::any_unit;
use crate::{
    MAX_LENGTH_IN_CODE_UNITS, MAX_SHORT_UTF16_LENGTH, SHORT_UTF16_FLAG, StorageKind, Utf16String, Utf16StringUnits,
    Utf16View, has_short_ascii_storage, has_short_storage,
};
use std::mem::MaybeUninit;

/// The same inline string with ASCII letters lowercased.
#[inline]
pub fn ascii_lowercase_short_raw(raw: usize) -> usize {
    change_short_ascii_case::<b'A'>(raw)
}

#[inline]
fn change_short_ascii_case<const FIRST: u8>(raw: usize) -> usize {
    debug_assert!(has_short_ascii_storage(raw));
    // The tag, padding and ASCII bytes are all below 0x80. Adding less than
    // 0x80 never carries across lanes, and the tag cannot be a letter.
    const ONES: usize = usize::MAX / 0xff;
    let at_least_first = raw.wrapping_add(ONES * (0x80 - FIRST as usize));
    let after_last = raw.wrapping_add(ONES * (0x80 - FIRST as usize - 26));
    let letters = at_least_first & !after_last & (ONES * 0x80);
    raw ^ (letters >> 2)
}

// Clear the top bit in each lane to prevent carries across code
// units. Exclude both the tag and any units that had that bit set.
#[inline]
fn change_short_case<const FIRST: u8, const BITS: usize>(raw: usize) -> usize {
    let mask = (1 << BITS) - 1;
    let ones = usize::MAX / mask;
    let high_bit = 1 << (BITS - 1);
    let low = raw & !(ones * high_bit);
    let at_least_first = low.wrapping_add(ones * (high_bit - FIRST as usize));
    let after_last = low.wrapping_add(ones * (high_bit - FIRST as usize - 26));
    let letters = at_least_first & !after_last & !raw & (ones * high_bit) & !mask;
    raw ^ (letters >> (BITS - 6))
}

impl Utf16String {
    #[inline]
    pub fn to_ascii_lowercase(&self) -> Self {
        self.to_ascii_case::<b'A'>()
    }

    #[inline]
    pub fn to_ascii_uppercase(&self) -> Self {
        self.to_ascii_case::<b'a'>()
    }

    #[inline]
    fn to_ascii_case<const FIRST: u8>(&self) -> Self {
        if has_short_ascii_storage(self.raw_identity()) {
            let raw = change_short_ascii_case::<FIRST>(self.raw_identity());
            // SAFETY: Only ASCII letters changed, preserving length and width.
            return unsafe { Self::from_raw_owned(raw) };
        }
        self.to_ascii_case_slow::<FIRST>()
    }

    fn to_ascii_case_slow<const FIRST: u8>(&self) -> Self {
        if has_short_storage(self.raw_identity()) {
            let raw = self.raw_identity();
            let raw = if raw & SHORT_UTF16_FLAG == 0 {
                change_short_case::<FIRST, 8>(raw)
            } else {
                change_short_case::<FIRST, 16>(raw)
            };
            // SAFETY: Only ASCII letters changed, so the tag and length still describe a short string.
            return unsafe { Self::from_short_word(raw) };
        }

        let units = self.as_units();
        if !Utf16View::from(units).contains_ascii_letters::<FIRST>() {
            return self.clone();
        }
        match units {
            Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
                let kind = StorageKind::one_byte(matches!(units, Utf16StringUnits::Ascii(_)));
                let result = Self::create_uninitialized(bytes.len(), kind);
                let storage = result.long_storage();
                for (index, &byte) in bytes.iter().enumerate() {
                    let mapped = byte ^ (u8::from(byte.wrapping_sub(FIRST) < 26) << 5);
                    // SAFETY: The new string has exactly one byte for each input byte.
                    unsafe { storage.add(index).write(mapped) };
                }
                result
            }
            Utf16StringUnits::Utf16(units) => {
                let result = Self::create_uninitialized(units.len(), StorageKind::Utf16);
                let storage = result.long_storage().cast::<u16>();
                for (index, &unit) in units.iter().enumerate() {
                    let mapped = unit ^ (u16::from(unit.wrapping_sub(u16::from(FIRST)) < 26) << 5);
                    // SAFETY: The new string has exactly one u16 for each input code unit.
                    unsafe { storage.add(index).write(mapped) };
                }
                result
            }
        }
    }

    /// Full lowercasing in the root locale where we can determine it locally.
    /// The caller must use Unicode case mapping for other strings.
    #[inline]
    pub fn try_to_lowercase(&self) -> Option<Self> {
        if has_short_ascii_storage(self.raw_identity()) {
            return Some(self.to_ascii_lowercase());
        }
        self.lowercase_slow()
    }

    fn lowercase_slow(&self) -> Option<Self> {
        match self.as_units() {
            Utf16StringUnits::Ascii(_) => Some(self.to_ascii_lowercase()),
            Utf16StringUnits::Latin1(bytes) => Some(self.map_latin1_case(bytes, lowercase)),
            Utf16StringUnits::Utf16(units) => ascii_case_is_sufficient(units).then(|| self.to_ascii_lowercase()),
        }
    }

    /// Full uppercasing in the root locale. Fall back to the caller's Unicode
    /// case mapper if the input is unsupported or the result would be too long.
    #[inline]
    pub fn try_to_uppercase(&self, max_length: usize) -> Option<Self> {
        if self.length_in_code_units() > max_length {
            return None;
        }
        if has_short_ascii_storage(self.raw_identity()) {
            return Some(self.to_ascii_uppercase());
        }
        self.uppercase_slow(max_length)
    }

    fn uppercase_slow(&self, max_length: usize) -> Option<Self> {
        match self.as_units() {
            Utf16StringUnits::Ascii(_) => Some(self.to_ascii_uppercase()),
            Utf16StringUnits::Latin1(bytes) => {
                if any_unit(bytes, |byte| matches!(byte, MICRO_SIGN | SHARP_S | Y_WITH_DIAERESIS)) {
                    return uppercase_extended(bytes, max_length);
                }
                Some(self.map_latin1_case(bytes, uppercase))
            }
            Utf16StringUnits::Utf16(units) => ascii_case_is_sufficient(units).then(|| self.to_ascii_uppercase()),
        }
    }

    fn map_latin1_case(&self, bytes: &[u8], map: impl Fn(u8) -> u8) -> Self {
        if !any_unit(bytes, |byte| map(byte) != byte) {
            return self.clone();
        }
        if bytes.len() < size_of::<usize>() {
            let output = Self::short_string_bytes(bytes).map(map);
            return Self::from_short_latin1(output, bytes.len());
        }
        // Every non-ASCII byte stays non-ASCII and every output fits in a byte.
        let result = Self::create_uninitialized(bytes.len(), StorageKind::Latin1);
        let storage = result.long_storage();
        for (index, &byte) in bytes.iter().enumerate() {
            // SAFETY: The new string holds exactly one byte per input byte.
            unsafe { storage.add(index).write(map(byte)) };
        }
        result
    }
}

// In strings made up of ASCII and these uncased blocks only the ASCII
// letters can change. A low surrogate cannot introduce a cased scalar
// because we allow only high surrogates for U+1F000..=U+1FFFF.
fn ascii_case_is_sufficient(units: &[u16]) -> bool {
    !any_unit(units, |unit| {
        let uncased = (unit <= 0x7f)
            | (0x0600..=0x0fff).contains(&unit) // Arabic through Tibetan
            | (0x2000..=0x206f).contains(&unit) // General punctuation
            | (0x3000..=0x9fff).contains(&unit) // CJK punctuation through unified ideographs
            | (0xac00..=0xd7a3).contains(&unit) // Hangul syllables
            | (0xd83c..=0xd83f).contains(&unit)
            | (0xdc00..=0xdfff).contains(&unit)
            | (0xfe00..=0xfe0f).contains(&unit); // Variation selectors
        !uncased
    })
}

const MICRO_SIGN: u8 = 0xb5;
const SHARP_S: u8 = 0xdf;
const Y_WITH_DIAERESIS: u8 = 0xff;

// In Latin-1 the two ranges of accented letters are interrupted by the
// multiplication and division signs. Leave both unchanged.
#[inline]
fn lowercase(byte: u8) -> u8 {
    let changes = byte.is_ascii_uppercase() | ((byte.wrapping_sub(0xc0) < 31) & (byte != 0xd7));
    byte | (u8::from(changes) << 5)
}

#[inline]
fn uppercase(byte: u8) -> u8 {
    let changes = byte.is_ascii_lowercase() | ((byte.wrapping_sub(0xe0) < 31) & (byte != 0xf7));
    byte ^ (u8::from(changes) << 5)
}

fn uppercase_extended(bytes: &[u8], max_length: usize) -> Option<Utf16String> {
    let length = bytes
        .len()
        .checked_add(bytes.iter().filter(|&&byte| byte == SHARP_S).count())?;
    if length > max_length.min(MAX_LENGTH_IN_CODE_UNITS) {
        return None;
    }

    // Only sharp S expands. Keep the runs between expansions vectorizable.
    fn write<T: From<u8>>(mut bytes: &[u8], mut output: &mut [MaybeUninit<T>], map: impl Fn(u8) -> T) {
        while let Some(index) = Utf16View::Latin1(bytes).find_code_unit(u16::from(SHARP_S)) {
            let (run, rest) = output.split_at_mut(index);
            for (dest, &byte) in run.iter_mut().zip(&bytes[..index]) {
                dest.write(map(byte));
            }
            rest[0].write(T::from(b'S'));
            rest[1].write(T::from(b'S'));
            bytes = &bytes[index + 1..];
            output = &mut rest[2..];
        }
        assert_eq!(output.len(), bytes.len());
        for (dest, &byte) in output.iter_mut().zip(bytes) {
            dest.write(map(byte));
        }
    }

    if any_unit(bytes, |byte| matches!(byte, MICRO_SIGN | Y_WITH_DIAERESIS)) {
        let map = |byte| match byte {
            MICRO_SIGN => 0x039c,
            Y_WITH_DIAERESIS => 0x0178,
            _ => u16::from(uppercase(byte)),
        };
        if length <= MAX_SHORT_UTF16_LENGTH {
            let mut output = [MaybeUninit::new(0); MAX_SHORT_UTF16_LENGTH];
            write(bytes, &mut output[..length], map);
            // SAFETY: Every unit was initialized to zero or overwritten by write().
            let output = output.map(|unit| unsafe { unit.assume_init() });
            return Some(Utf16String::from_short_wide(&output[..length]));
        }
        let result = Utf16String::create_uninitialized(length, StorageKind::Utf16);
        // SAFETY: The new allocation has room for exactly `length` aligned UTF-16 code units.
        let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), length) };
        write(bytes, output, map);
        return Some(result);
    }

    let is_ascii = !any_unit(bytes, |byte| !byte.is_ascii() & (byte != SHARP_S));
    if length < size_of::<usize>() {
        let mut output = [MaybeUninit::new(0); size_of::<usize>()];
        write(bytes, &mut output[..length], uppercase);
        // SAFETY: Every byte was initialized to zero or overwritten by write().
        let output = output.map(|byte| unsafe { byte.assume_init() });
        return Some(Utf16String::from_short_latin1(output, length));
    }

    let result = Utf16String::create_uninitialized(length, StorageKind::one_byte(is_ascii));
    // SAFETY: The new allocation has room for exactly `length` bytes.
    let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), length) };
    write(bytes, output, uppercase);
    Some(result)
}

#[cfg(all(test, ladybird_links_ak))]
mod tests {
    use super::*;

    #[test]
    fn only_uncased_blocks_bypass_unicode_mapping() {
        for scalar in (128..=0x1ffff).filter_map(char::from_u32) {
            if ascii_case_is_sufficient(scalar.encode_utf16(&mut [0; 2])) {
                assert!(scalar.to_lowercase().eq([scalar]));
                assert!(scalar.to_uppercase().eq([scalar]));
            }
        }

        let mixed = Utf16String::from_utf8("日a🌠Z한。");
        assert_eq!(mixed.try_to_lowercase().unwrap(), "日a🌠z한。");
        assert_eq!(mixed.try_to_uppercase(7).unwrap(), "日A🌠Z한。");
        let context = Utf16String::from_utf8("AΣ");
        assert!(context.try_to_lowercase().is_none());
        let supplementary = Utf16String::from_utf8("𐐀𐐨");
        assert!(supplementary.try_to_uppercase(4).is_none());
    }

    #[test]
    fn root_case_mappings_cover_latin1_including_expansion_and_widening() {
        let all: Vec<u8> = (0..=255).collect();
        for input in all.chunks(1).chain(all.chunks(17)).chain([
            all.as_slice(),
            b"Stra\xdfe",
            b"\xdf\xdf",
            b"a\xdf\xe9",
            b"\xb5\xdf\xff",
            b"no change",
            b"abc\0\xdf\0DEF",
            b"\xdf\xdf\xdf\xdf",
        ]) {
            let string = Utf16String::from_latin1(input);
            let text: String = input.iter().copied().map(char::from).collect();
            let lower = Utf16String::from_utf8(&text.to_lowercase());
            let upper = Utf16String::from_utf8(&text.to_uppercase());
            assert_eq!(string.try_to_lowercase(), Some(lower));
            let length = upper.length_in_code_units();
            assert_eq!(string.try_to_uppercase(length), Some(upper));
            assert_eq!(string.try_to_uppercase(length - 1), None);
        }
    }
    #[test]
    fn ascii_case_mapping_keeps_non_ascii_units_and_reuses_unchanged_storage() {
        let bytes: Vec<u16> = (0..=255).collect();
        let wide = [0x100, 0x141, 0x161, 0xd800, 0xffff, 0xdc00, 0];
        let mixed = [bytes.as_slice(), &wide].concat();
        for input in [&[][..], bytes.as_slice(), mixed.as_slice(), &wide] {
            for length in 0..=input.len() {
                let input = &input[..length];
                let string = Utf16String::from_utf16(input);
                for (result, map) in [
                    (string.to_ascii_lowercase(), u8::to_ascii_lowercase as fn(&u8) -> u8),
                    (string.to_ascii_uppercase(), u8::to_ascii_uppercase),
                ] {
                    let expected: Vec<_> = input
                        .iter()
                        .map(|&unit| u8::try_from(unit).map_or(unit, |byte| u16::from(map(&byte))))
                        .collect();
                    assert_eq!(result.to_utf16().as_ref(), expected);
                    if expected == input {
                        assert_eq!(result.raw_identity(), string.raw_identity());
                    }
                }
            }
        }
        for byte in 0..=127 {
            for length in 1..size_of::<usize>() {
                let bytes = &[byte; size_of::<usize>()][..length];
                let string = Utf16String::from_ascii(bytes);
                assert_eq!(
                    string.to_ascii_lowercase(),
                    Utf16String::from_ascii(&bytes.to_ascii_lowercase())
                );
                assert_eq!(
                    string.to_ascii_uppercase(),
                    Utf16String::from_ascii(&bytes.to_ascii_uppercase())
                );
            }
        }
    }
}
