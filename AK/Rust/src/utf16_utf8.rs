/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! UTF-16 validation, surrogate handling and conversion to UTF-8 and WTF-8.

use crate::Utf16View;
use std::mem::MaybeUninit;

#[cfg(target_arch = "x86_64")]
mod avx2;
#[cfg(target_arch = "x86_64")]
mod avx512;
pub(crate) mod decode;
#[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
mod neon;
mod scan;
#[cfg(target_arch = "x86_64")]
mod sse;

pub(crate) use scan::count_surrogate_pairs;
pub use scan::validate_utf16;

#[cfg(target_arch = "x86_64")]
#[inline]
fn has_avx512_encoder() -> bool {
    is_x86_feature_detected!("avx512vbmi2")
        && is_x86_feature_detected!("avx512vbmi")
        && is_x86_feature_detected!("avx512bw")
        && is_x86_feature_detected!("avx512vl")
        && is_x86_feature_detected!("bmi2")
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn has_sse4_1_with_popcnt() -> bool {
    is_x86_feature_detected!("ssse3") && is_x86_feature_detected!("sse4.1") && is_x86_feature_detected!("popcnt")
}

/// The number of bytes needed to encode `bytes` as UTF-8.
#[inline]
pub fn utf8_length_from_latin1(bytes: &[u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: The CPU supports AVX-512BW.
        return unsafe { avx512::latin1_length(bytes) };
    }
    let (blocks, tail) = bytes.as_chunks::<32>();
    let high = |word: usize| (word & 0x8080_8080_8080_8080).count_ones() as usize;
    let mut length = bytes.len() + count_non_ascii(blocks);
    let (words, tail) = tail.as_chunks::<8>();
    for word in words {
        length += high(usize::from_ne_bytes(*word));
    }
    if !tail.is_empty() {
        length += high(usize::from_ne_bytes(crate::Utf16String::short_string_bytes(tail)));
    }
    length
}

#[inline]
fn count_non_ascii(blocks: &[[u8; 32]]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if blocks.len() >= 8 && is_x86_feature_detected!("avx2") {
        // SAFETY: The CPU supports AVX2.
        return unsafe { avx2::count_non_ascii(blocks) };
    }
    let mut count = 0;
    for block in blocks {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::*;
            // SAFETY: Each block contains two full SSE2 vectors or one AVX2 vector.
            #[cfg(target_feature = "avx2")]
            let mask = unsafe { _mm256_movemask_epi8(_mm256_loadu_si256(block.as_ptr().cast())) as u32 };
            #[cfg(not(target_feature = "avx2"))]
            let mask = unsafe {
                let a = _mm_movemask_epi8(_mm_loadu_si128(block.as_ptr().cast())) as u32;
                let b = _mm_movemask_epi8(_mm_loadu_si128(block.as_ptr().add(16).cast())) as u32;
                (b << 16) | a
            };
            count += mask.count_ones() as usize;
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            count += usize::from(block.iter().map(|b| b >> 7).sum::<u8>());
        }
    }
    count
}

/// Writes the UTF-8 encoding of `bytes` and returns the number of initialized bytes.
///
/// # Safety
///
/// `output` must have room for at least `utf8_length_from_latin1(bytes)` bytes.
#[inline]
pub unsafe fn convert_latin1_to_utf8(bytes: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    debug_assert!(output.len() >= utf8_length_from_latin1(bytes));
    #[cfg(target_arch = "x86_64")]
    {
        if has_avx512_encoder() {
            // SAFETY: The CPU supports all of the encoder's target features, and
            // the caller guarantees space for the result.
            return unsafe { avx512::latin1(bytes, output) };
        }
        if has_sse4_1_with_popcnt() {
            // SAFETY: The CPU supports SSSE3, SSE4.1 and POPCNT. See above for capacity.
            return unsafe { sse::latin1(bytes, output) };
        }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    if bytes.len() >= 8 {
        // SAFETY: NEON is enabled and the caller guarantees enough space.
        return unsafe { neon::latin1(bytes, output) };
    }
    encode_latin1_scalar(bytes, output)
}

#[inline]
fn encode_latin1_scalar(bytes: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut length = 0;
    for &byte in bytes {
        if byte.is_ascii() {
            output[length].write(byte);
            length += 1;
        } else {
            output[length].write(0xc0 | (byte >> 6));
            output[length + 1].write(0x80 | (byte & 0x3f));
            length += 2;
        }
    }
    length
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnpairedSurrogate {
    Replace,
    Reject,
    Preserve,
}

impl Utf16View<'_> {
    /// Returns UTF-8 text with one U+FFFD in place of each unpaired surrogate.
    pub fn to_utf8(self) -> String {
        let mut output = Vec::new();
        self.encode_into(&mut output, UnpairedSurrogate::Replace).unwrap();
        // SAFETY: Replacement produces only Unicode scalar values.
        unsafe { String::from_utf8_unchecked(output) }
    }

    /// Rejects unpaired surrogates instead of replacing them.
    pub fn to_utf8_if_well_formed(self) -> Option<String> {
        let mut output = Vec::new();
        self.encode_into(&mut output, UnpairedSurrogate::Reject)?;
        // SAFETY: Successful conversion with this policy produces only Unicode scalar values.
        Some(unsafe { String::from_utf8_unchecked(output) })
    }

    /// Encodes an unpaired surrogate as its own three-byte sequence.
    pub fn append_as_wtf8_to(self, output: &mut Vec<u8>) {
        self.encode_into(output, UnpairedSurrogate::Preserve).unwrap();
    }

    pub fn to_wtf8(self) -> Vec<u8> {
        let mut output = Vec::new();
        self.append_as_wtf8_to(&mut output);
        output
    }

    #[inline(always)]
    fn encode_into(self, output: &mut Vec<u8>, policy: UnpairedSurrogate) -> Option<()> {
        match self {
            Self::Latin1(bytes) => {
                if crate::is_ascii(bytes) {
                    append_bytes(output, bytes);
                } else {
                    append_latin1(output, bytes);
                }
                Some(())
            }
            Self::Utf16(units) => append_utf16(output, units, policy),
        }
    }
}

#[inline]
fn append_bytes(output: &mut Vec<u8>, bytes: &[u8]) {
    if output.capacity() == 0 {
        *output = bytes.to_vec();
    } else {
        output.extend_from_slice(bytes);
    }
}

// An empty output can use an exact allocation, skipping the vector
// growth policy on the common path that returns a new string.
#[inline]
fn reserve_bytes(output: &mut Vec<u8>, length: usize) {
    if output.capacity() == 0 {
        *output = Vec::with_capacity(length);
    } else {
        output.reserve(length);
    }
}

#[inline(always)]
fn append_latin1(output: &mut Vec<u8>, bytes: &[u8]) {
    reserve_bytes(output, utf8_length_from_latin1(bytes));
    // SAFETY: There is room for the encoding, and the converter initializes exactly the bytes it reports.
    unsafe {
        let written = convert_latin1_to_utf8(bytes, output.spare_capacity_mut());
        output.set_len(output.len() + written);
    }
}

#[inline]
fn append_utf16(output: &mut Vec<u8>, units: &[u16], policy: UnpairedSurrogate) -> Option<()> {
    if units.len() < 4 {
        return append_scalar(output, units, policy);
    }
    append_bulk_utf16(output, units, policy)
}

fn append_bulk_utf16(output: &mut Vec<u8>, units: &[u16], policy: UnpairedSurrogate) -> Option<()> {
    #[cfg(target_arch = "x86_64")]
    if has_avx512_encoder() {
        // SAFETY: All target features used by the encoder are present.
        return unsafe { avx512::append(output, units, policy) };
    }
    if validate_utf16(units) {
        // SAFETY: We just validated the entire input.
        unsafe { append_valid_utf16(output, units) };
        return Some(());
    }
    if policy == UnpairedSurrogate::Reject {
        return None;
    }
    reserve_bytes(output, utf8_length_with_unpaired_surrogates(units));
    append_mixed(output, units, policy)
}

/// The UTF-8 byte count including three bytes for each unpaired surrogate, whether
/// it will be replaced by U+FFFD or encoded as WTF-8.
fn utf8_length_with_unpaired_surrogates(units: &[u16]) -> usize {
    let extra: usize = units
        .iter()
        .map(|&unit| usize::from(unit > 0x7f) + usize::from(unit > 0x7ff))
        .sum();
    let pairs = count_surrogate_pairs(units);
    units.len() + extra - 2 * pairs
}

/// The number of bytes of the UTF-8 encoding of a well-formed UTF-16 string.
pub fn utf8_length_from_valid_utf16(units: &[u16]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx512bw") {
        // SAFETY: The CPU supports AVX-512BW.
        return unsafe { avx512::length(units) };
    }
    let mut length = units.len();
    // Each unit contributes at most two extra bytes. Keep the sum in
    // u16 so the compiler can count sixteen bits at a time per lane.
    for chunk in units.chunks(u16::MAX as usize / 2) {
        let extra = chunk
            .iter()
            .map(|&unit| {
                let three = (unit > 0x7ff) & (unit.wrapping_sub(0xd800) >= 0x800);
                u16::from(unit > 0x7f) + u16::from(three)
            })
            .sum::<u16>();
        length += usize::from(extra);
    }
    length
}

/// Writes the UTF-8 encoding of a well-formed UTF-16 string to the start of `output`, which need not be initialized,
/// and returns the number of bytes it wrote, which are initialized afterwards.
///
/// # Safety
///
/// `units` must be well-formed UTF-16 and `output` must have room for
/// `utf8_length_from_valid_utf16(units)` bytes.
pub unsafe fn convert_valid_utf16_to_utf8(units: &[u16], output: &mut [MaybeUninit<u8>]) -> usize {
    debug_assert!(validate_utf16(units));
    debug_assert!(output.len() >= utf8_length_from_valid_utf16(units));
    #[cfg(target_arch = "x86_64")]
    {
        if has_avx512_encoder() {
            // SAFETY: The caller guarantees valid input and sufficient output space.
            // The CPU supports all of the encoder's target features.
            return unsafe { avx512::encode(output, units, None) };
        }
        if has_sse4_1_with_popcnt() {
            // SAFETY: As above. AVX2 also uses the SSE encoder for short tails.
            if units.len() >= 28 && is_x86_feature_detected!("avx2") {
                return unsafe { avx2::encode(units, output) };
            }
            return unsafe { sse::encode_tail(units, output, 0) };
        }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little", target_feature = "neon"))]
    if units.len() >= 8 {
        // SAFETY: NEON is enabled and the caller guarantees valid input and sufficient output space.
        return unsafe { neon::encode(units, output) };
    }
    encode_scalar(units, 0, output)
}

// A SIMD block may end in the middle of a valid pair. Emit two bytes per
// surrogate so the tail can start with the low half of such a pair.
// The high ten bits contribute (high - 0xd800 + 64) << 10 to the scalar
// value, including the 0x10000 offset. Its bottom two bits move to the
// third output byte, which is emitted with the low surrogate.
#[inline]
fn encode_scalar(units: &[u16], start: usize, output: &mut [MaybeUninit<u8>]) -> usize {
    let mut written = 0;
    for i in start..units.len() {
        let unit = units[i];
        let last = 0x80 | (unit as u8 & 0x3f);
        let mut write = |byte| {
            output[written].write(byte);
            written += 1;
        };
        match unit {
            0..=0x7f => write(unit as u8),
            0x80..=0x7ff => {
                write(0xc0 | (unit >> 6) as u8);
                write(last);
            }
            0xd800..=0xdbff => {
                let high = unit - 0xd7c0;
                write(0xf0 | (high >> 8) as u8);
                write(0x80 | ((high >> 2) as u8 & 0x3f));
            }
            0xdc00..=0xdfff => {
                write(0x80 | ((units[i - 1] as u8 & 3) << 4) | ((unit >> 6) as u8 & 0xf));
                write(last);
            }
            _ => {
                write(0xe0 | (unit >> 12) as u8);
                write(0x80 | ((unit >> 6) as u8 & 0x3f));
                write(last);
            }
        }
    }
    written
}

/// Append the well-formed prefix and return the number of input code units consumed.
pub fn append_utf16_as_utf8_up_to_unpaired_surrogate(output: &mut Vec<u8>, units: &[u16]) -> usize {
    let length = scan::valid_prefix(units);
    if length != 0 {
        // SAFETY: valid_prefix stops before the first unpaired surrogate.
        unsafe { append_valid_utf16(output, &units[..length]) };
    }
    length
}

/// # Safety
///
/// `units` must be well-formed UTF-16.
unsafe fn append_valid_utf16(output: &mut Vec<u8>, units: &[u16]) {
    if output.spare_capacity_mut().len() < 3 * units.len() {
        reserve_bytes(output, utf8_length_from_valid_utf16(units));
    }
    // SAFETY: Each validated code unit takes at most three bytes. If that
    // much space wasn't available we reserved the exact size above.
    unsafe {
        let written = convert_valid_utf16_to_utf8(units, output.spare_capacity_mut());
        output.set_len(output.len() + written);
    }
}

const SCALAR_BLOCK_UNITS: usize = 32;

fn append_mixed(output: &mut Vec<u8>, units: &[u16], policy: UnpairedSurrogate) -> Option<()> {
    let mut units = units;
    while units.len() >= SCALAR_BLOCK_UNITS {
        // Keep long well-formed runs on the bulk path. Limit retries on dense
        // malformed input by decoding a chunk at a time around each failure.
        let valid = append_utf16_as_utf8_up_to_unpaired_surrogate(output, units);
        units = &units[valid..];
        if units.is_empty() {
            break;
        }
        let mut count = units.len().min(SCALAR_BLOCK_UNITS);
        if count < units.len() && crate::unicode_utils::is_utf16_high_surrogate(units[count - 1]) {
            count -= 1;
        }
        append_scalar(output, &units[..count], policy)?;
        units = &units[count..];
    }
    append_scalar(output, units, policy)
}

fn append_scalar(output: &mut Vec<u8>, units: &[u16], policy: UnpairedSurrogate) -> Option<()> {
    if let &[unit] = units
        && let Some(character) = char::from_u32(u32::from(unit))
    {
        append_bytes(output, character.encode_utf8(&mut [0; 3]).as_bytes());
        return Some(());
    }

    // Encode the whole block before growing the vector. A single code
    // unit needs at most three bytes and a surrogate pair needs four.
    let mut buffer = [0; 3 * SCALAR_BLOCK_UNITS];
    let mut written = 0;
    for result in char::decode_utf16(units.iter().copied()) {
        let character = match result {
            Ok(character) => character,
            Err(error) => match policy {
                UnpairedSurrogate::Reject => return None,
                UnpairedSurrogate::Replace => char::REPLACEMENT_CHARACTER,
                UnpairedSurrogate::Preserve => {
                    let surrogate = error.unpaired_surrogate();
                    buffer[written..written + 3].copy_from_slice(&[
                        0xed,
                        0x80 | ((surrogate >> 6) & 0x3f) as u8,
                        0x80 | (surrogate & 0x3f) as u8,
                    ]);
                    written += 3;
                    continue;
                }
            },
        };
        written += character.encode_utf8(&mut buffer[written..]).len();
    }
    append_bytes(output, &buffer[..written]);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_bytes(expected: &[u8], encode: impl FnOnce(&mut [MaybeUninit<u8>]) -> usize) {
        let mut bytes = vec![MaybeUninit::new(0xfe); expected.len() + 64];
        let end = 32 + expected.len();
        assert_eq!(encode(&mut bytes[32..end]), expected.len());
        // SAFETY: All bytes start initialized, including the guard regions.
        let bytes = unsafe { bytes.assume_init_ref() };
        assert_eq!(bytes[..32], [0xfe; 32]);
        assert_eq!(bytes[32..end], *expected);
        assert_eq!(bytes[end..], [0xfe; 32]);
    }

    fn check_encoders(units: &[u16], expected: &[u8]) {
        assert_eq!(utf8_length_from_valid_utf16(units), expected.len());
        check_bytes(expected, |dest| encode_scalar(units, 0, dest));
        // SAFETY: This is a valid prefix, and check_bytes provides exactly
        // the size of its UTF-8 encoding. Also test the narrower backends
        // directly, even on CPUs where a wider one is selected by default.
        check_bytes(expected, |dest| unsafe { convert_valid_utf16_to_utf8(units, dest) });
        #[cfg(target_arch = "x86_64")]
        if has_sse4_1_with_popcnt() {
            check_bytes(expected, |dest| unsafe { sse::encode_tail(units, dest, 0) });
            if is_x86_feature_detected!("avx2") {
                check_bytes(expected, |dest| unsafe { avx2::encode(units, dest) });
            }
        }
    }

    fn check_repair(units: &[u16], expected: &str) {
        let check = |repair: &dyn Fn(&mut [MaybeUninit<u16>])| {
            let mut output = vec![MaybeUninit::new(0xfeed); units.len() + 32];
            let end = 16 + units.len();
            repair(&mut output[16..end]);
            // SAFETY: All code units were initialized before the call.
            let output = unsafe { output.assume_init_ref() };
            assert_eq!(output[..16], [0xfeed; 16]);
            assert!(output[16..end].iter().copied().eq(expected.encode_utf16()));
            assert_eq!(output[end..], [0xfeed; 16]);
        };
        check(&|dest| scan::repair(units, dest));
        check(&|dest| scan::portable_repair(units, dest));
        #[cfg(target_arch = "x86_64")]
        {
            if units.len() >= 16 && is_x86_feature_detected!("sse4.1") {
                // SAFETY: The CPU supports SSE4.1.
                check(&|dest| unsafe { sse::repair(units, dest) });
            }
            if units.len() >= 32 && is_x86_feature_detected!("avx2") {
                // SAFETY: The CPU supports AVX2.
                check(&|dest| unsafe { avx2::repair(units, dest) });
            }
        }
    }

    fn check_utf16(units: &[u16]) {
        let view = Utf16View::Utf16(units);
        let expected = char::decode_utf16(units.iter().copied()).count();
        assert_eq!(view.length_in_code_points(), expected);
        #[cfg(target_arch = "x86_64")]
        if units.len() >= 16 && has_sse4_1_with_popcnt() {
            // SAFETY: Each backend has its required features and at least
            // one full block, even on CPUs that normally use AVX-512.
            let pairs = units.len() - expected;
            assert_eq!(unsafe { sse::count_surrogate_pairs(units) }, pairs);
            if units.len() >= 32 && is_x86_feature_detected!("avx2") {
                assert_eq!(unsafe { avx2::count_surrogate_pairs(units) }, pairs);
            }
        }
        let valid = String::from_utf16(units);
        assert_eq!(validate_utf16(units), valid.is_ok());
        #[cfg(ladybird_links_ak)]
        {
            let replacement = view.replace_unpaired_surrogates();
            assert_eq!(replacement.is_none(), valid.is_ok());
            if let Some(replacement) = replacement {
                assert!(
                    replacement
                        .to_utf16()
                        .iter()
                        .copied()
                        .eq(String::from_utf16_lossy(units).encode_utf16())
                );
            }
        }
        let lossy = String::from_utf16_lossy(units);
        assert_eq!(view.to_utf8(), lossy);
        assert_eq!(view.to_utf8_if_well_formed(), valid.ok());
        let prefix: String = char::decode_utf16(units.iter().copied())
            .map_while(Result::ok)
            .collect();
        let length = prefix.encode_utf16().count();
        let mut buffer = vec![0xfe];
        assert_eq!(
            append_utf16_as_utf8_up_to_unpaired_surrogate(&mut buffer, units),
            length
        );
        assert_eq!(buffer[0], 0xfe);
        assert_eq!(&buffer[1..], prefix.as_bytes());
        check_encoders(&units[..length], prefix.as_bytes());
        check_repair(units, &lossy);
        let mut expected = Vec::new();
        for decoded in char::decode_utf16(units.iter().copied()) {
            match decoded {
                Ok(character) => expected.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes()),
                Err(error) => {
                    let unit = error.unpaired_surrogate();
                    expected.extend_from_slice(&[
                        0xe0 | (unit >> 12) as u8,
                        0x80 | ((unit >> 6) & 0x3f) as u8,
                        0x80 | (unit & 0x3f) as u8,
                    ]);
                }
            }
        }
        assert_eq!(utf8_length_with_unpaired_surrogates(units), expected.len());
        assert_eq!(view.to_wtf8(), expected);
        let mut output = Vec::with_capacity(3 + expected.len());
        output.extend_from_slice(b"abc");
        view.append_as_wtf8_to(&mut output);
        assert_eq!(&output[..3], b"abc");
        assert_eq!(&output[3..], expected);
    }

    #[test]
    fn utf8_packing_masks_and_unaligned_tails() {
        for mask in 0u16..=255 {
            let bytes: Vec<_> = (0..128)
                .map(|i| if mask & (1 << (i % 8)) == 0 { b'A' } else { 0xc3 })
                .collect();
            let input = &bytes[usize::from(mask % 32)..];
            let expected: String = input.iter().copied().map(char::from).collect();
            check_bytes(expected.as_bytes(), |dest| encode_latin1_scalar(input, dest));
            // SAFETY: The destination holds exactly the encoded length.
            check_bytes(expected.as_bytes(), |dest| unsafe {
                convert_latin1_to_utf8(input, dest)
            });
            #[cfg(target_arch = "x86_64")]
            if has_sse4_1_with_popcnt() {
                check_bytes(expected.as_bytes(), |dest| unsafe { sse::latin1(input, dest) });
            }
            let units: Vec<_> = (0..128)
                .map(|i| [0x41, 0x7ff, 0x800, 0x4e2d][usize::from((mask >> (i % 4 * 2)) & 3)])
                .collect();
            check_utf16(&units[usize::from(mask % 32)..]);
        }
    }

    #[test]
    fn wtf8_appends_reuse_spare_capacity_and_keep_existing_bytes() {
        let views = [
            Utf16View::Latin1(b"ab\0"),
            Utf16View::Latin1(b"\xe9"),
            Utf16View::Utf16(&[0x65e5]),
            Utf16View::Utf16(&[0xd83d, 0xde00, 0xdc00]),
            Utf16View::Utf16(&[0x800; 65]),
        ];
        let mut expected = "ab\0é日😀".as_bytes().to_vec();
        expected.extend_from_slice(&[0xed, 0xb0, 0x80]);
        expected.extend_from_slice("\u{800}".repeat(65).as_bytes());

        let mut output = Vec::new();
        for view in views {
            view.append_as_wtf8_to(&mut output);
        }
        assert_eq!(output, expected);

        let allocation = output.as_ptr();
        output.clear();
        for view in views {
            view.append_as_wtf8_to(&mut output);
        }
        assert_eq!(output.as_ptr(), allocation);
        assert_eq!(output, expected);
    }

    #[test]
    fn latin1_utf8_encodes_high_bytes_in_both_widths() {
        let bytes: Vec<_> = (0..=255).rev().collect();
        for length in 0..=bytes.len() {
            let input = &bytes[..length];
            let expected: String = input.iter().copied().map(char::from).collect();
            let view = Utf16View::Latin1(input);
            assert_eq!(utf8_length_from_latin1(input), expected.len());
            // SAFETY: The destination holds exactly the encoded length.
            check_bytes(expected.as_bytes(), |dest| unsafe {
                convert_latin1_to_utf8(input, dest)
            });
            #[cfg(target_arch = "x86_64")]
            if has_sse4_1_with_popcnt() {
                check_bytes(expected.as_bytes(), |dest| unsafe { sse::latin1(input, dest) });
            }
            assert_eq!(view.to_utf8(), expected);
            assert_eq!(view.to_wtf8(), expected.as_bytes());
            check_utf16(&input.iter().copied().map(u16::from).collect::<Vec<_>>());
        }
    }

    #[test]
    fn encode_ascii_runs_separated_by_multibyte_characters() {
        for offset in 0..128 {
            for sequence in [&[0xe9][..], &[0x7ff], &[0x800], &[0xd800, 0xdc00]] {
                let mut units = vec![0x61; offset];
                units.extend_from_slice(sequence);
                units.extend([0x20; 130]);
                units.extend_from_slice(sequence);
                check_utf16(&units);
            }
        }
        // The last group of 32 Latin-1 bytes can be all ASCII. Its
        // encoded length can be less than the size of one vector.
        for offset in 0..64 {
            let mut input = [b'a'; 64];
            input[offset] = 0xff;
            let expected: String = input.iter().copied().map(char::from).collect();
            // SAFETY: The destination holds exactly the encoded length.
            check_bytes(expected.as_bytes(), |dest| unsafe {
                convert_latin1_to_utf8(&input, dest)
            });
        }
    }

    #[test]
    fn utf8_handles_each_byte_length_and_partial_blocks() {
        for length in 0..=131 {
            let units: Vec<_> = [0, 0x7f, 0x80, 0x7ff, 0x800, 0xd7ff, 0xe000, 0xffff]
                .into_iter()
                .cycle()
                .take(length)
                .collect();
            check_utf16(&units);
        }
    }

    #[test]
    fn repair_surrogates_across_vector_and_tail_boundaries() {
        let pattern = [0x61, 0xd800, 0xdbff, 0xdc00, 0xdfff, 0x800, 0xd800, 0xdfff, 0xdbff];
        let input = pattern.repeat(16);
        for offset in 0..pattern.len() {
            for length in 63..=128 {
                let units = &input[offset..offset + length];
                check_repair(units, &String::from_utf16_lossy(units));
            }
        }
    }

    #[test]
    fn utf8_pairs_and_lone_surrogates_across_block_boundaries() {
        for position in 0..=99 {
            for sequence in [
                &[0xd800][..],
                &[0xdfff],
                &[0xd800, 0xdc00],
                &[0xdbff, 0xdfff],
                &[0xd800, 0xdbff, 0xdc00, 0xdc00],
            ] {
                let mut units = vec![0x61; position];
                units.extend_from_slice(sequence);
                check_utf16(&units);
                units.resize(140, 0x800);
                check_utf16(&units);
            }
        }
        check_utf16(&[0xdc00; 257]);
        check_utf16(&[0xd800; 257]);

        // A successful block can end in a high surrogate. Check where
        // validation stops when the following block has a broken pair.
        let mut units = vec![0x61; 129];
        units.extend([0xd800, 0xdc00].repeat(128));
        for index in 190..=260 {
            let original = units[index];
            units[index] = 0x800;
            check_utf16(&units);
            units[index] = original;
        }

        // Cross a reduction boundary with a pair, and exceed the range of
        // a single 16-bit accumulator.
        let mut units = vec![0x400];
        units.extend([0xd801, 0xdc00].repeat(65537));
        check_utf16(&units);
    }
}
