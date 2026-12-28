/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod flags;
#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
mod neon;
mod wide;
#[cfg(target_arch = "x86_64")]
mod x86;

#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
use neon as simd;
#[cfg(target_arch = "x86_64")]
use x86 as simd;

use crate::utf16_view::any_unit;
use crate::{
    MAX_LENGTH_IN_CODE_UNITS, SHORT_UTF16_FLAG, StorageKind, Utf16String, Utf16StringUnits, Utf16View,
    has_short_ascii_storage, has_short_storage,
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

#[inline]
fn map_short_latin1<const UPPER: bool>(raw: usize) -> Option<Utf16String> {
    #[cfg(target_arch = "x86_64")]
    let mapped = simd::map_short::<UPPER>(raw)?;
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    // SAFETY: This module is enabled only on AArch64 with NEON.
    let mapped = unsafe { simd::map_short::<UPPER>(raw) }?;
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
    )))]
    let mapped = usize::from_le_bytes(try_map_latin1_case::<UPPER, _>(raw.to_le_bytes())?);
    // SAFETY: The byte-string tag is smaller than 'A'. Without expansion
    // or widening, the width and length bits remain valid.
    Some(unsafe { Utf16String::from_short_word(mapped) })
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
            Utf16StringUnits::Utf16(units) => self.map_ascii_wide::<FIRST>(units),
        }
    }

    fn map_ascii_wide<const FIRST: u8>(&self, units: &[u16]) -> Self {
        if has_short_storage(self.raw_identity()) {
            let raw = change_short_case::<FIRST, 16>(self.raw_identity());
            // SAFETY: Only ASCII letters changed, preserving length and width.
            return unsafe { Self::from_short_word(raw) };
        }
        let result = Self::create_uninitialized(units.len(), StorageKind::Utf16);
        let storage = result.long_storage().cast::<u16>();
        for (index, &unit) in units.iter().enumerate() {
            let mapped = unit ^ (u16::from(unit.wrapping_sub(u16::from(FIRST)) < 26) << 5);
            // SAFETY: The new string has exactly one u16 for each code unit.
            unsafe { storage.add(index).write(mapped) };
        }
        result
    }

    /// Full lowercasing in the root locale. Return None if the result
    /// exceeds the requested limit in UTF-16 code units.
    #[inline]
    pub fn try_to_lowercase(&self, max_length: usize) -> Option<Self> {
        if has_short_ascii_storage(self.raw_identity()) {
            if crate::short_length(self.raw_identity()) > max_length {
                return None;
            }
            return Some(self.to_ascii_lowercase());
        }
        self.lowercase_slow(max_length)
    }

    fn lowercase_slow(&self, max_length: usize) -> Option<Self> {
        if has_short_storage(self.raw_identity()) && self.raw_identity() & SHORT_UTF16_FLAG == 0 {
            if crate::short_length(self.raw_identity()) > max_length {
                return None;
            }
            return map_short_latin1::<false>(self.raw_identity());
        }
        match self.as_units() {
            Utf16StringUnits::Ascii(bytes) => (bytes.len() <= max_length).then(|| self.to_ascii_lowercase()),
            Utf16StringUnits::Latin1(bytes) => {
                (bytes.len() <= max_length).then(|| self.map_latin1_case::<false>(bytes))
            }
            Utf16StringUnits::Utf16(units) => wide::map::<false>(self, units, max_length),
        }
    }

    /// Full uppercasing in the root locale, with the same limit as lowercasing.
    #[inline]
    pub fn try_to_uppercase(&self, max_length: usize) -> Option<Self> {
        if has_short_ascii_storage(self.raw_identity()) {
            if crate::short_length(self.raw_identity()) > max_length {
                return None;
            }
            return Some(self.to_ascii_uppercase());
        }
        self.uppercase_slow(max_length)
    }

    fn uppercase_slow(&self, max_length: usize) -> Option<Self> {
        match self.as_units() {
            Utf16StringUnits::Ascii(bytes) => (bytes.len() <= max_length).then(|| self.to_ascii_uppercase()),
            Utf16StringUnits::Latin1(bytes) => {
                if bytes.len() > max_length {
                    return None;
                }
                if has_short_storage(self.raw_identity()) {
                    return map_short_latin1::<true>(self.raw_identity())
                        .or_else(|| uppercase_short(bytes, max_length));
                }
                if bytes.len() < size_of::<usize>() {
                    return uppercase_short(bytes, max_length);
                }
                let shape = UppercaseShape::analyze(bytes);
                if shape.extra != 0 || shape.wide {
                    return uppercase_extended(bytes, max_length, shape);
                }
                Some(self.map_latin1_case::<true>(bytes))
            }
            Utf16StringUnits::Utf16(units) => wide::map::<true>(self, units, max_length),
        }
    }

    fn map_latin1_case<const UPPER: bool>(&self, bytes: &[u8]) -> Self {
        let map = |byte| if UPPER { uppercase(byte) } else { lowercase(byte) };
        if bytes.len() < size_of::<usize>() {
            let output = Self::short_string_bytes(bytes).map(map);
            return Self::from_short_latin1(output, bytes.len());
        }
        if !any_unit(bytes, changes_case::<UPPER>) {
            return self.clone();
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

const MICRO_SIGN: u8 = 0xb5;
const SHARP_S: u8 = 0xdf;
const Y_WITH_DIAERESIS: u8 = 0xff;

// In Latin-1 the two ranges of accented letters are interrupted by the
// multiplication and division signs. Leave both unchanged.
#[inline]
fn changes_case<const UPPER: bool>(byte: u8) -> bool {
    let shift = if UPPER { 0x20 } else { 0 };
    (byte.wrapping_sub(b'A' + shift) < 26) | ((byte.wrapping_sub(0xc0 + shift) < 31) & (byte != 0xd7 + shift))
}

#[inline]
fn lowercase(byte: u8) -> u8 {
    byte | (u8::from(changes_case::<false>(byte)) << 5)
}

#[inline]
fn uppercase(byte: u8) -> u8 {
    byte ^ (u8::from(changes_case::<true>(byte)) << 5)
}

/// Map a fixed block of Latin-1 in the root locale. An uppercase
/// mapping that expands or needs UTF-16 must use the full string path.
#[inline]
pub fn try_map_latin1_case<const UPPER: bool, const N: usize>(mut bytes: [u8; N]) -> Option<[u8; N]> {
    // Collect exceptional lanes alongside the mapping so the loop
    // vectorizes and we only branch once per block.
    let mut extended = [0; N];
    for (byte, flag) in bytes.iter_mut().zip(&mut extended) {
        if UPPER {
            *flag = u8::from(matches!(*byte, MICRO_SIGN | SHARP_S | Y_WITH_DIAERESIS));
            *byte = uppercase(*byte);
        } else {
            *byte = lowercase(*byte);
        }
    }
    (!UPPER || extended == [0; N]).then_some(bytes)
}

#[inline]
fn uppercase_wide(byte: u8) -> u16 {
    match byte {
        MICRO_SIGN => 0x039c,
        Y_WITH_DIAERESIS => 0x0178,
        _ => u16::from(uppercase(byte)),
    }
}

// The largest possible result of uppercasing an inline string is two
// units per byte, even when both widening and expansion are needed.
fn uppercase_short(bytes: &[u8], max_length: usize) -> Option<Utf16String> {
    let mut buffer = [0u16; 2 * (size_of::<usize>() - 1)];
    let mut length = 0;
    for &byte in bytes {
        let mapped = match byte {
            SHARP_S => {
                buffer[length] = u16::from(b'S');
                length += 1;
                u16::from(b'S')
            }
            _ => uppercase_wide(byte),
        };
        buffer[length] = mapped;
        length += 1;
    }
    (length <= max_length).then(|| Utf16String::from_utf16(&buffer[..length]))
}

#[derive(Default)]
struct UppercaseShape {
    extra: usize,
    wide: bool,
    non_ascii: bool,
}

impl UppercaseShape {
    #[inline]
    fn analyze(bytes: &[u8]) -> Self {
        let mut shape = Self::default();
        let mut update = |block: &[u8; 64]| {
            let mut count = 0u8;
            let mut wide = false;
            let mut non_ascii = false;
            for &byte in block {
                count += u8::from(byte == SHARP_S);
                wide |= (byte == MICRO_SIGN) | (byte == Y_WITH_DIAERESIS);
                non_ascii |= !byte.is_ascii() & (byte != SHARP_S);
            }
            shape.extra += usize::from(count);
            shape.wide |= wide;
            shape.non_ascii |= non_ascii;
        };
        let (blocks, tail) = bytes.as_chunks::<64>();
        for block in blocks {
            update(block);
        }
        #[cfg(target_arch = "x86_64")]
        if !tail.is_empty() && is_x86_feature_detected!("avx512bw") {
            use core::arch::x86_64::*;
            // SAFETY: Load only the tail, leaving inactive lanes zero.
            unsafe {
                let lanes = (1u64 << tail.len()) - 1;
                let input = _mm512_maskz_loadu_epi8(lanes, tail.as_ptr().cast());
                let matches = |byte| _mm512_cmpeq_epi8_mask(input, _mm512_set1_epi8(byte as i8));
                let sharp = matches(SHARP_S);
                shape.extra += sharp.count_ones() as usize;
                shape.wide |= matches(MICRO_SIGN) | matches(Y_WITH_DIAERESIS) != 0;
                shape.non_ascii |= _mm512_movepi8_mask(input) & !sharp != 0;
            }
            return shape;
        }
        if !tail.is_empty() {
            let mut block = [0; 64];
            block[..tail.len()].copy_from_slice(tail);
            update(&block);
        }
        shape
    }
}

/// # Safety
///
/// `output` has room for exactly `length` result units. Each unit is
/// two bytes if `WIDE`, otherwise one. Only sharp S can expand.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3,sse4.1,popcnt"))]
#[cfg_attr(target_feature = "avx2", target_feature(enable = "avx2"))]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
unsafe fn uppercase_shuffled<const WIDE: bool>(mut bytes: &[u8], output: *mut u8, length: usize) {
    let stride = if WIDE { 2 } else { 1 };
    let mut offset = 0;
    while !bytes.is_empty() {
        // SAFETY: Each input byte produces at least one unit, and the
        // offset counts the output for the prefix already consumed.
        let dest = unsafe { output.add(offset * stride) };
        #[cfg(target_feature = "avx2")]
        if let Some(block)=bytes.first_chunk::<32>()
            // SAFETY: At least 32 units remain and AVX2 is enabled.
            && unsafe{simd::try_uppercase_32::<WIDE>(block,dest)}
        {
            offset += 32;
            bytes = &bytes[32..];
            continue;
        }
        let mut tail = [0; 16];
        let block = bytes.first_chunk::<16>().unwrap_or_else(|| {
            tail[..bytes.len()].copy_from_slice(bytes);
            &tail
        });
        // Process 16 bytes at once unless there is a sharp S. In that
        // case duplicate each of the first eight letters and shuffle
        // away the unwanted copies, keeping both S bytes for each ß.
        let (pair, consumed, produced) = simd::uppercase_block::<WIDE>(block);
        let remaining = length - offset;
        // SAFETY: Both vectors are initialized. The next iteration
        // overwrites any excess lanes of a full store, and the last
        // store excludes all padding.
        unsafe {
            if remaining >= 16 {
                dest.copy_from_nonoverlapping(pair.as_ptr().cast(), 16 * stride);
            } else {
                dest.copy_from_nonoverlapping(pair.as_ptr().cast(), remaining * stride);
            }
        }
        if consumed >= bytes.len() {
            return;
        }
        bytes = &bytes[consumed..];
        offset += produced;
    }
}

fn uppercase_extended(bytes: &[u8], max_length: usize, shape: UppercaseShape) -> Option<Utf16String> {
    let length = bytes.len().checked_add(shape.extra)?;
    if length > max_length.min(MAX_LENGTH_IN_CODE_UNITS) {
        return None;
    }
    let kind = if shape.wide {
        StorageKind::Utf16
    } else {
        StorageKind::one_byte(!shape.non_ascii)
    };
    let result = Utf16String::create_uninitialized(length, kind);
    // SAFETY: We counted the extra S for every sharp S before allocating,
    // and selected UTF-16 whenever a micro sign or ÿ needs widening.
    unsafe {
        if shape.wide {
            write_uppercase::<true>(bytes, result.long_storage(), length);
        } else {
            write_uppercase::<false>(bytes, result.long_storage(), length);
        }
    }
    Some(result)
}

/// # Safety
///
/// The allocation must fit the entire uppercase result at the specified
/// width, including any extra units for sharp S.
unsafe fn write_uppercase<const WIDE: bool>(bytes: &[u8], output: *mut u8, length: usize) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw")
        && is_x86_feature_detected!("avx512vl")
        && is_x86_feature_detected!("avx512vbmi2")
        && is_x86_feature_detected!("bmi2")
    {
        if WIDE && length == bytes.len() {
            // The one-to-one loop vectorizes without a compression mask.
            for (index, &byte) in bytes.iter().enumerate() {
                // SAFETY: Each byte has exactly one UTF-16 slot.
                unsafe {
                    output.cast::<u16>().add(index).write(uppercase_wide(byte));
                }
            }
        } else {
            // SAFETY: All required features are present and the caller
            // has allocated the complete uppercase result.
            unsafe {
                simd::uppercase_expanding::<WIDE>(bytes, output);
            }
        }
        return;
    }
    #[cfg(target_arch = "x86_64")]
    let shuffle =
        is_x86_feature_detected!("ssse3") && is_x86_feature_detected!("sse4.1") && is_x86_feature_detected!("popcnt");
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    let shuffle = true;
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
    ))]
    if shuffle {
        // SAFETY: The target supports byte shuffles and the caller
        // has allocated the complete uppercase result.
        unsafe {
            uppercase_shuffled::<WIDE>(bytes, output, length);
        }
        return;
    }
    if WIDE {
        // SAFETY: There are exactly `length` aligned UTF-16 slots.
        let units = unsafe { crate::slice_from_raw_parts_mut(output.cast(), length) };
        write_portable(bytes, units, uppercase_wide);
    } else {
        // SAFETY: There are exactly `length` byte slots.
        let units = unsafe { crate::slice_from_raw_parts_mut(output.cast(), length) };
        write_portable(bytes, units, uppercase);
    }
}

fn write_portable<T: From<u8>>(bytes: &[u8], output: &mut [MaybeUninit<T>], map: impl Fn(u8) -> T) {
    let mut offset = 0;
    for &byte in bytes {
        if byte == SHARP_S {
            output[offset].write(T::from(b'S'));
            output[offset + 1].write(T::from(b'S'));
            offset += 2;
        } else {
            output[offset].write(map(byte));
            offset += 1;
        }
    }
    assert_eq!(offset, output.len());
}

#[cfg(all(test, ladybird_links_ak))]
mod tests {
    use super::*;

    #[test]
    fn only_uncased_blocks_bypass_unicode_mapping() {
        for scalar in '\u{80}'..=char::MAX {
            if wide::ascii_case_is_sufficient(scalar.encode_utf16(&mut [0; 2])) {
                assert!(scalar.to_lowercase().eq([scalar]));
                assert!(scalar.to_uppercase().eq([scalar]));
            }
        }
        let mixed = Utf16String::from_utf8("日a🌠Z한。");
        assert_eq!(mixed.try_to_lowercase(7).unwrap(), "日a🌠z한。");
        assert_eq!(mixed.try_to_uppercase(7).unwrap(), "日A🌠Z한。");
    }

    fn check_root_case(text: &str) {
        let input = Utf16String::from_utf8(text);
        for (map, expected) in [
            (
                Utf16String::try_to_lowercase as fn(&Utf16String, usize) -> Option<Utf16String>,
                text.to_lowercase(),
            ),
            (Utf16String::try_to_uppercase, text.to_uppercase()),
        ] {
            let expected = Utf16String::from_utf8(&expected);
            let length = expected.length_in_code_units();
            if length != 0 {
                assert!(map(&input, length - 1).is_none());
            }
            let actual = map(&input, length).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(
                std::mem::discriminant(&actual.as_units()),
                std::mem::discriminant(&expected.as_units())
            );
            if input == expected {
                assert_eq!(actual.raw_identity(), input.raw_identity());
            }
        }
    }

    #[test]
    fn root_case_mappings_cover_every_unicode_scalar() {
        let mut scalars = '\0'..=char::MAX;
        while !scalars.is_empty() {
            let text: String = scalars.by_ref().take(509).collect();
            check_root_case(&text);
        }
    }

    #[test]
    fn context_expansion_and_narrowing_across_blocks() {
        check_root_case("");
        for text in ["A", "AΣ", "ΣΣ", "𐐀𐐨", "ıß", "ıſ", "Ÿ", "İ", "Σ\u{301}", "\u{1df95}"] {
            check_root_case(text);
        }
        for length in 0..=96 {
            let prefix = "A".repeat(length);
            let marks = "\u{301}".repeat(length);
            for text in [
                "İΐΣΣ",
                "ΣΑ Σ\u{200d}Σ",
                "𐐨Σ𐐀",
                "ﬃΣß",
                "Ա日Σİ",
                "ΜῷΣ",
                "\u{1e922}𐐨\u{1e922}",
                "\u{1df95}𐐨",
            ] {
                check_root_case(&format!("{prefix}{text}{prefix}"));
            }
            check_root_case(&format!("Α{marks}Σ{marks}"));
            check_root_case(&format!("Α{marks}Σ{marks}𐐀"));
            check_root_case(&format!("{prefix}İ{prefix}"));
            check_root_case(&format!("{prefix}ſ{prefix}"));
            check_root_case(&format!("{prefix}Ÿ{prefix}"));
        }
    }

    #[test]
    fn unpaired_surrogates_are_preserved_and_break_sigma_context() {
        let input = Utf16String::from_utf16(&[0x41, 0xd801, 0x3a3, 0x41, 0x3a3, 0xdc00, 0x41]);
        assert_eq!(
            input.try_to_lowercase(7).unwrap().to_utf16().as_ref(),
            [0x61, 0xd801, 0x3c3, 0x61, 0x3c2, 0xdc00, 0x61]
        );
        let input = Utf16String::from_utf16(&[0xd801, 0xdf, 0xdc00, 0x390]);
        assert_eq!(
            input.try_to_uppercase(7).unwrap().to_utf16().as_ref(),
            [0xd801, 0x53, 0x53, 0xdc00, 0x399, 0x308, 0x301]
        );
        assert!(input.try_to_uppercase(6).is_none());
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
            assert_eq!(string.try_to_lowercase(input.len()), Some(lower));
            assert!(string.try_to_lowercase(input.len() - 1).is_none());
            let length = upper.length_in_code_units();
            assert_eq!(string.try_to_uppercase(length), Some(upper));
            assert_eq!(string.try_to_uppercase(length - 1), None);
        }
    }

    #[test]
    fn fixed_latin1_blocks_detect_widening_and_expansion_in_every_lane() {
        for lane in 0..32 {
            for byte in 0..=u8::MAX {
                let mut bytes = [0; 32];
                bytes[lane] = byte;
                let source = char::from(byte);
                let mut expected = [0; 32];
                expected[lane] = source.to_lowercase().next().unwrap() as u8;
                assert_eq!(try_map_latin1_case::<false, _>(bytes), Some(expected));

                let mut upper = source.to_uppercase();
                let first = upper.next().unwrap();
                let fits = u8::try_from(u32::from(first)).is_ok() && upper.next().is_none();
                expected[lane] = first as u8;
                assert_eq!(try_map_latin1_case::<true, _>(bytes), fits.then_some(expected));
            }
        }
    }

    #[test]
    fn uppercase_across_expansion_and_width_boundaries() {
        fn check(bytes: &[u8]) {
            let input = Utf16String::from_latin1(bytes);
            let expected: String = bytes
                .iter()
                .copied()
                .map(char::from)
                .flat_map(char::to_uppercase)
                .collect();
            let expected = Utf16String::from_utf8(&expected);
            let length = expected.length_in_code_units();
            assert!(input.try_to_uppercase(length - 1).is_none());
            let actual = input.try_to_uppercase(length).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(
                std::mem::discriminant(&actual.as_units()),
                std::mem::discriminant(&expected.as_units())
            );
        }

        // Every possible choice of duplicated letters in an eight-byte group.
        for mask in 0u16..=255 {
            let mut input = *b"abcdefgh";
            for (index, byte) in input.iter_mut().enumerate() {
                if mask & (1 << index) != 0 {
                    *byte = SHARP_S;
                }
            }
            check(&input);
            check(&[&input[..], b"\x00\xb5\xff"].concat());
        }

        for length in 1..=193 {
            let mut input = vec![SHARP_S; length];
            check(&input);
            input[length - 1] = Y_WITH_DIAERESIS;
            check(&input);
            input.fill(b'a');
            input[length / 2] = SHARP_S;
            check(&input);
            input[0] = MICRO_SIGN;
            check(&input);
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
