/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Decode UTF-8 and WTF-8 directly into AK's Latin-1 or UTF-16 storage.
//!
//! For validated inputs, one scan gives both the allocation
//! size and the storage width. Only UTF-8 leading bytes above C3 can
//! introduce a code point outside Latin-1.
//!
//! In a mixed block, associate each output unit with the last input byte
//! needed to compute it. Discard leading bytes and the first continuation
//! after a three- or four-byte lead. A four-byte sequence contributes a
//! high surrogate on its third byte and a low surrogate on its fourth.
//! Three bytes of lookbehind suffice even when a sequence spans blocks.
//!
//! For consecutive input bytes a, b, c, d, the low byte of a decoded
//! unit comes from the last six bits of the final byte and the bottom
//! two bits of its predecessor. For a low surrogate, set the top six
//! bits of the unit to 110111. The high surrogate is the exception. It
//! is 0xd7c0 + ((a & 7) << 8 | (b & 63) << 2 | (c & 63) >> 4).
//! When computing its two bytes separately the 0xc0 bias carries into
//! the upper byte exactly when b >= 0x90.

use crate::{StorageKind, Utf16FlyString, Utf16String, Utf16View};
use core::mem::MaybeUninit;

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod avx512;
pub(crate) mod checked;
#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
mod neon;
#[cfg(target_arch = "x86_64")]
mod sse;

// Both input formats use the same counting and decoding rules. Only
// a Rust str or successful byte validation can produce this view.
#[derive(Clone, Copy)]
pub(crate) struct Validated<'a>(&'a [u8]);

impl<'a> From<&'a str> for Validated<'a> {
    #[inline]
    fn from(text: &'a str) -> Self {
        Self(text.as_bytes())
    }
}

const LAST_LATIN1_LEAD: u8 = 0xc3;
const LAST_TWO_BYTE_LEAD: u8 = 0xdf;

#[derive(Clone, Copy)]
enum Encoding {
    Latin1,
    Variable,
    Two,
    Three,
    Four,
}

#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) length: usize,
    encoding: Encoding,
}

impl Shape {
    #[inline]
    fn new(bytes: usize, length: usize, all_pairs: bool, contains_above: impl Fn(u8) -> bool) -> Self {
        // Three is the maximum byte count per UTF-16 unit. Four-byte
        // scalars consume two units. A ratio of two is sufficient only
        // when we can also exclude longer sequences or prove that every
        // code point is supplementary.
        let encoding = if !contains_above(LAST_LATIN1_LEAD) {
            Encoding::Latin1
        } else if bytes < 128 {
            Encoding::Variable
        } else if length.checked_mul(3) == Some(bytes) {
            Encoding::Three
        } else if length * 2 != bytes {
            Encoding::Variable
        } else if all_pairs {
            Encoding::Four
        } else if !contains_above(LAST_TWO_BYTE_LEAD) {
            Encoding::Two
        } else {
            Encoding::Variable
        };
        Self { length, encoding }
    }

    #[inline]
    pub(crate) fn kind(self) -> StorageKind {
        match self.encoding {
            Encoding::Latin1 => StorageKind::Latin1,
            _ => StorageKind::Utf16,
        }
    }
}

// Use the high nibble of each byte to count 0 for a continuation, 1
// for ASCII or a BMP lead and 2 for a four-byte lead.
const UNITS_PER_BYTE: [u8; 16] = [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1, 2];

// For SSE and AVX2, count UTF-16 units in the low nibble and BMP
// scalars in the high nibble. A batch of seven vectors fits both
// counts in one byte. As above, index by the high nibble of each byte.
#[cfg(target_arch = "x86_64")]
const UNITS_AND_BMP: [u8; 16] = [
    0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0, 0, 0, 0, 0x11, 0x11, 0x11, 2,
];

// Shuffle the selected words to the front of a 16-byte vector. Latin-1
// uses the same table with the word indices converted to byte indices.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
))]
static PACK: [[u8; 16]; 256] = {
    let mut table = [[0xff; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let mut lane = 0;
        let mut position = 0;
        while lane < 8 {
            if mask & (1 << lane) != 0 {
                table[mask][position] = lane * 2;
                table[mask][position + 1] = lane * 2 + 1;
                position += 2;
            }
            lane += 1;
        }
        mask += 1;
    }
    table
};

impl Validated<'_> {
    #[inline]
    pub(crate) fn analyze(self) -> Shape {
        let text = self.0;
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vbmi") {
                // SAFETY: The CPU supports AVX-512BW and VBMI.
                return unsafe { avx512::analyze(text) };
            }
            if super::has_sse4_1_with_popcnt() {
                // SAFETY: The CPU supports SSSE3, SSE4.1 and POPCNT.
                return unsafe { sse::analyze(text) };
            }
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
        {
            // SAFETY: NEON is enabled for this build.
            unsafe { neon::analyze(text) }
        }
        #[cfg(not(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")))]
        {
            let mut length = 0;
            let mut maximum = 0;
            let mut widths = 0;
            for &byte in text {
                let units = UNITS_PER_BYTE[usize::from(byte >> 4)];
                length += usize::from(units);
                maximum = maximum.max(byte);
                widths |= units;
            }
            Shape::new(text.len(), length, widths & 1 == 0, |limit| maximum > limit)
        }
    }

    /// # Safety
    ///
    /// All characters must fit in Latin-1 and `output` must hold one byte per
    /// character.
    #[inline]
    pub(crate) unsafe fn decode_latin1(self, output: &mut [MaybeUninit<u8>]) -> usize {
        let text = self.0;
        #[cfg(target_arch = "x86_64")]
        {
            // SAFETY: The caller guarantees sufficient capacity and Latin-1
            // input. Select a backend only if all required features are present.
            if is_x86_feature_detected!("avx512bw") && is_x86_feature_detected!("avx512vbmi2") {
                return unsafe { avx512::decode_latin1(text, output) };
            }
            if super::has_sse4_1_with_popcnt() {
                return unsafe { sse::decode_latin1(text, output) };
            }
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
        {
            // SAFETY: NEON is enabled and all characters fit in Latin-1.
            unsafe { neon::decode_latin1(text, output) }
        }
        #[cfg(not(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")))]
        {
            let mut length = 0;
            let mut bytes = text.iter().copied();
            while let Some(lead) = bytes.next() {
                let byte = if lead.is_ascii() {
                    lead
                } else {
                    lead << 6 | (bytes.next().unwrap() & 63)
                };
                output[length].write(byte);
                length += 1;
            }
            length
        }
    }

    /// # Safety
    ///
    /// `output` must have room for the UTF-16 encoding of `self`.
    #[inline]
    unsafe fn decode_utf16(self, output: &mut [MaybeUninit<u16>]) -> usize {
        let text = self.0;
        #[cfg(target_arch = "x86_64")]
        {
            // SAFETY: The caller guarantees sufficient capacity, and each
            // backend is selected only when all required features are present.
            if is_x86_feature_detected!("avx512bw")
                && is_x86_feature_detected!("avx512vbmi2")
                && is_x86_feature_detected!("avx512vbmi")
            {
                return unsafe { avx512::decode_utf16(text, output) };
            }
            if super::has_sse4_1_with_popcnt() {
                return unsafe { sse::decode_utf16(text, output) };
            }
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
        {
            // SAFETY: NEON is enabled and the caller guarantees enough room.
            unsafe { neon::decode_utf16(text, output) }
        }
        #[cfg(not(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")))]
        {
            checked::scalar_checked_utf16::<true>(text, output).unwrap()
        }
    }

    // A fixed stride lets LLVM vectorize the conversion without any masks
    // for the variable number of output units. The width is known exactly.
    #[inline(never)]
    fn fill_fixed(self, output: &mut [MaybeUninit<u16>], shape: Shape) -> usize {
        let text = self.0;
        let output = &mut output[..shape.length];
        match shape.encoding {
            Encoding::Two => {
                let (pairs, _) = text.as_chunks::<2>();
                assert_eq!(pairs.len(), output.len());
                for ([a, b], dst) in pairs.iter().zip(output) {
                    dst.write((u16::from(a & 31) << 6) | u16::from(b & 63));
                }
            }
            Encoding::Three => {
                let (triples, _) = text.as_chunks::<3>();
                assert_eq!(triples.len(), output.len());
                for ([a, b, c], dst) in triples.iter().zip(output) {
                    dst.write((u16::from(*a) << 12) | (u16::from(b & 63) << 6) | u16::from(c & 63));
                }
            }
            Encoding::Four => {
                let (quads, _) = text.as_chunks::<4>();
                assert_eq!(quads.len() * 2, output.len());
                for ([a, b, c, d], [high, low]) in quads.iter().zip(output.as_chunks_mut::<2>().0) {
                    // Bias the upper ten bits by 0xd800 - (0x10000 >> 10).
                    high.write(
                        0xd7c0 + ((u16::from(a & 7) << 8) | (u16::from(b & 63) << 2) | (u16::from(c & 63) >> 4)),
                    );
                    low.write(0xdc00 | (u16::from(c & 15) << 6) | u16::from(d & 63));
                }
            }
            Encoding::Latin1 | Encoding::Variable => unreachable!(),
        }
        shape.length
    }

    /// # Safety
    ///
    /// `shape` must describe `self`, and `output` must hold `shape.length` units.
    #[inline]
    pub(crate) unsafe fn write_utf16(self, output: &mut [MaybeUninit<u16>], shape: Shape) -> usize {
        if matches!(shape.encoding, Encoding::Variable | Encoding::Latin1) {
            // SAFETY: The caller guarantees space for the entire result.
            return unsafe { self.decode_utf16(output) };
        }
        self.fill_fixed(output, shape)
    }

    fn to_non_ascii_string(self) -> Utf16String {
        debug_assert!(self.0.len() > SHORT_BYTES);
        let shape = self.analyze();
        if shape.kind() == StorageKind::Latin1 && shape.length < size_of::<usize>() {
            let mut bytes = [MaybeUninit::new(0); size_of::<usize>()];
            // SAFETY: Analysis verified Latin-1 representability and the exact size.
            let written = unsafe { self.decode_latin1(&mut bytes[..shape.length]) };
            assert_eq!(written, shape.length);
            // SAFETY: Every byte was initialized to zero or overwritten by the decoder.
            return Utf16String::from_short_latin1(bytes.map(|byte| unsafe { byte.assume_init() }), written);
        }
        let result = Utf16String::create_uninitialized(shape.length, shape.kind());
        let dest = result.long_storage();
        // SAFETY: This fresh allocation has the exact width and length
        // determined by analyzing the same input. The decoder initializes
        // the whole payload before we publish the result.
        let written = unsafe {
            if shape.kind() == StorageKind::Latin1 {
                self.decode_latin1(crate::slice_from_raw_parts_mut(dest.cast(), shape.length))
            } else {
                self.write_utf16(crate::slice_from_raw_parts_mut(dest.cast(), shape.length), shape)
            }
        };
        assert_eq!(shape.length, written);
        result
    }
}

// Avoid setting up the vector decoder for very small inputs.
pub(crate) const SHORT_BYTES: usize = 9;

#[inline]
pub(crate) fn short_units<'a>(text: &str, output: &'a mut [u16; SHORT_BYTES]) -> &'a [u16] {
    let mut length = 0;
    for unit in text.encode_utf16() {
        output[length] = unit;
        length += 1;
    }
    &output[..length]
}

/// Decode UTF-8 directly to a buffer of UTF-16 code units.
pub fn utf16_from_utf8(text: &str) -> Vec<u16> {
    if crate::is_ascii(text.as_bytes()) {
        return Utf16View::Latin1(text.as_bytes()).to_utf16();
    }
    if text.len() <= SHORT_BYTES {
        return short_units(text, &mut [0; SHORT_BYTES]).to_vec();
    }
    let input = Validated::from(text);
    let shape = input.analyze();
    let mut output = Vec::with_capacity(shape.length);
    // SAFETY: The output has room for the exact number of units reported
    // by analyze for this input. write_utf16 initializes that prefix.
    unsafe {
        let written = input.write_utf16(output.spare_capacity_mut(), shape);
        assert_eq!(written, shape.length);
        output.set_len(written);
    }
    output
}

pub(crate) fn from_non_ascii(text: &str) -> Utf16String {
    if text.len() <= SHORT_BYTES {
        return Utf16String::from_utf16(short_units(text, &mut [0; SHORT_BYTES]));
    }
    Validated::from(text).to_non_ascii_string()
}

// Bound stack usage both for interning and for comparing with a str.
// Each byte contributes at most one unit to the UTF-16 output.
const BUFFER_SIZE: usize = 512;

pub(crate) fn intern_non_ascii(text: &str) -> Utf16FlyString {
    if text.len() <= SHORT_BYTES {
        return Utf16FlyString::from_utf16(short_units(text, &mut [0; SHORT_BYTES]));
    }
    if text.len() > BUFFER_SIZE {
        return Utf16FlyString::from_utf16_string(&from_non_ascii(text));
    }
    // A wide lead tells us the storage kind immediately. For short
    // strings the buffer is large enough to skip the counting pass.
    let input = Validated::from(text);
    let mut units = [MaybeUninit::uninit(); BUFFER_SIZE];
    if text.as_bytes()[0] > LAST_LATIN1_LEAD && text.len() < 128 {
        // SAFETY: The stack buffer holds at least text.len() code units.
        let decoded = unsafe {
            let length = input.decode_utf16(&mut units);
            units[..length].assume_init_ref()
        };
        return Utf16FlyString::from_utf16(decoded);
    }
    let shape = input.analyze();
    if shape.kind() == StorageKind::Latin1 {
        let mut bytes = [MaybeUninit::uninit(); BUFFER_SIZE];
        // SAFETY: All characters fit in Latin-1. The converter writes
        // exactly the reported bytes within the stack buffer.
        let decoded = unsafe {
            let length = input.decode_latin1(&mut bytes);
            bytes[..length].assume_init_ref()
        };
        return Utf16FlyString::from_latin1(decoded);
    }
    // SAFETY: The shape was calculated above for this text and the
    // buffer holds the entire output.
    let decoded = unsafe {
        let length = input.write_utf16(&mut units, shape);
        units[..length].assume_init_ref()
    };
    Utf16FlyString::from_utf16(decoded)
}

pub(crate) fn equal_utf8(mut view: Utf16View<'_>, mut text: &str) -> bool {
    while !text.is_empty() {
        let (prefix, rest) = text.split_at(text.floor_char_boundary(BUFFER_SIZE));
        let input = Validated::from(prefix);
        let length = match view {
            Utf16View::Latin1(current) => {
                if input.analyze().kind() != StorageKind::Latin1 {
                    return false;
                }
                let mut bytes = [MaybeUninit::uninit(); BUFFER_SIZE];
                // SAFETY: Every character fits in Latin-1, and the
                // decoder initializes no more than prefix.len() bytes.
                let decoded = unsafe {
                    let length = input.decode_latin1(&mut bytes);
                    bytes[..length].assume_init_ref()
                };
                if current.get(..decoded.len()) != Some(decoded) {
                    return false;
                }
                decoded.len()
            }
            Utf16View::Utf16(current) => {
                let mut units = [MaybeUninit::uninit(); BUFFER_SIZE];
                // SAFETY: The decoder initializes the reported prefix
                // of at most prefix.len() code units.
                let decoded = unsafe {
                    let length = input.decode_utf16(&mut units);
                    units[..length].assume_init_ref()
                };
                if current.get(..decoded.len()) != Some(decoded) {
                    return false;
                }
                decoded.len()
            }
        };
        view = view.slice(length..view.len());
        text = rest;
    }
    view.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_buffer<T: Copy + Eq + core::fmt::Debug>(
        expected: &[T],
        sentinel: T,
        decode: impl FnOnce(&mut [MaybeUninit<T>]) -> usize,
    ) {
        let mut buffer = vec![MaybeUninit::new(sentinel); expected.len() + 64];
        assert_eq!(decode(&mut buffer[32..32 + expected.len()]), expected.len());
        // SAFETY: All slots were initialized before the call and the
        // decoder only writes the requested code units.
        let buffer = unsafe { buffer.assume_init_ref() };
        assert_eq!(&buffer[..32], &[sentinel; 32]);
        assert_eq!(&buffer[32..32 + expected.len()], expected);
        assert_eq!(&buffer[32 + expected.len()..], &[sentinel; 32]);
    }

    fn check(text: &str) {
        let expected: Vec<_> = text.encode_utf16().collect();
        assert_eq!(utf16_from_utf8(text), expected);
        let latin1 = expected.iter().all(|&unit| unit <= 0xff);
        let shape = Validated::from(text).analyze();
        assert_eq!(shape.length, expected.len());
        assert_eq!(shape.kind() == StorageKind::Latin1, latin1);
        // SAFETY: The buffer has the exact length of the UTF-16 result.
        check_buffer(&expected, 0xabab, |output| unsafe {
            Validated::from(text).decode_utf16(output)
        });
        if !latin1 {
            check_buffer(&expected, 0xabab, |output| unsafe {
                Validated::from(text).write_utf16(output, shape)
            });
        }
        #[cfg(target_arch = "x86_64")]
        if super::super::has_sse4_1_with_popcnt() {
            // SAFETY: Check the shorter vectors even on AVX-512 machines.
            let shape = unsafe { sse::analyze(text.as_bytes()) };
            assert_eq!(shape.length, expected.len());
            assert_eq!(shape.kind() == StorageKind::Latin1, latin1);
            check_buffer(&expected, 0xabab, |output| unsafe {
                sse::decode_utf16(text.as_bytes(), output)
            });
        }
        assert!(Utf16View::Utf16(&expected) == text);
        if latin1 {
            let bytes: Vec<_> = expected.iter().map(|&unit| unit as u8).collect();
            // SAFETY: All characters fit in Latin-1. The output has one
            // byte for every character, surrounded by initialized guards.
            check_buffer(&bytes, 0xab, |output| unsafe {
                Validated::from(text).decode_latin1(output)
            });
            #[cfg(target_arch = "x86_64")]
            if super::super::has_sse4_1_with_popcnt() {
                check_buffer(&bytes, 0xab, |output| unsafe {
                    sse::decode_latin1(text.as_bytes(), output)
                });
            }
            assert!(Utf16View::Latin1(&bytes) == text);
        }
    }

    #[test]
    fn decode_all_unicode_scalars() {
        check(&(0..=255).map(char::from).collect::<String>());
        check(&(0..=0x10ffff).filter_map(char::from_u32).collect::<String>());
    }

    #[test]
    fn decoding_straddles_blocks_and_matches_the_reported_length() {
        for start in 0..=65 {
            let prefix = "A".repeat(start);
            for sample in ["", "é", "é\0ÿ", "Ā", "語", "𐀀", "\u{10ffff}", "ß🦆\0語"] {
                check(&format!("{prefix}{sample}"));
                check(&format!("{prefix}{sample}{}ÿ", "a".repeat(132 - start)));
            }
        }
        for sample in ["é", "Ā", "語", "😀", "😀Ā", "a語", "😀語A", "A😀ß語\0"] {
            let text = sample.repeat(271);
            check(&text);
            for end in [127, 128, 129, 254, 255, 256, 511, 512, 513] {
                check(&text[..text.floor_char_boundary(end)]);
            }
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn interning_and_comparison_across_buffer_boundaries() {
        for sample in ["sÿ", "çáñ", "Ā", "語", "😀", "É😀\0語"] {
            for length in [0, 7, 9, 15, 127, 510, 511, 512, 1023] {
                let text = format!("{}{sample}{sample}", "x".repeat(length));
                let mut expected: Vec<_> = text.encode_utf16().collect();
                let string = Utf16String::from_utf8(&text);
                assert!(string == text.as_str());
                assert_eq!(string.to_utf16().as_ref(), expected);
                assert_eq!(Utf16FlyString::from_utf8(&text), Utf16FlyString::from_utf16(&expected));
                assert!(string != &text[..length + sample.len()]);
                *expected.last_mut().unwrap() ^= 1;
                assert!(Utf16View::Utf16(&expected) != text.as_str());
            }
        }
    }
}
