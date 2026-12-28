/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{MICRO_SIGN, SHARP_S, Y_WITH_DIAERESIS};
use crate::utf16_pack::TWO;
use core::arch::x86_64::*;

#[inline]
fn map_latin1_block<const UPPER: bool>(bytes: __m128i) -> __m128i {
    // SAFETY: SSE2 is always present on x86-64.
    unsafe {
        // Bias an unsigned wrapping subtraction into the signed comparison range.
        let in_range = |start: u8, len: i8| {
            _mm_cmplt_epi8(
                _mm_add_epi8(bytes, _mm_set1_epi8(128u8.wrapping_sub(start) as i8)),
                _mm_set1_epi8(i8::MIN + len),
            )
        };
        let shift = if UPPER { 0x20 } else { 0 };
        let ascii = in_range(b'A' + shift, 26);
        let latin1 = in_range(0xc0 + shift, 31);
        let gap = _mm_cmpeq_epi8(bytes, _mm_set1_epi8((0xd7u8 + shift) as i8));
        let change = _mm_or_si128(ascii, _mm_andnot_si128(gap, latin1));
        _mm_xor_si128(bytes, _mm_and_si128(change, _mm_set1_epi8(0x20)))
    }
}

#[inline]
pub(super) fn map_short<const UPPER: bool>(raw: usize) -> Option<usize> {
    // SAFETY: SSE2 is always present on x86-64.
    let mapped = unsafe {
        let bytes = _mm_cvtsi64_si128(raw as i64);
        if UPPER {
            // Setting bit 5 folds both 0xdf and 0xff to 0xff.
            let extended = _mm_cmpeq_epi8(_mm_or_si128(bytes, _mm_set1_epi8(0x20)), _mm_set1_epi8(-1));
            let micro = _mm_cmpeq_epi8(bytes, _mm_set1_epi8(MICRO_SIGN as i8));
            if _mm_movemask_epi8(_mm_or_si128(extended, micro)) != 0 {
                return None;
            }
        }
        _mm_cvtsi128_si64(map_latin1_block::<UPPER>(bytes)) as usize
    };
    Some(mapped)
}

/// # Safety
///
/// `output` holds the entire uppercase result, with two-byte elements
/// if `WIDE`. The caller has counted all expansions and checked the width.
#[target_feature(enable = "avx512bw,avx512vl,avx512vbmi2,bmi2")]
pub(super) unsafe fn uppercase_expanding<const WIDE: bool>(bytes: &[u8], output: *mut u8) {
    let mut offset = 0;
    let mut convert = |input: __m256i, active: u64| {
        let units = _mm512_cvtepu8_epi16(input);
        let equal = |c| _mm512_cmpeq_epi16_mask(units, _mm512_set1_epi16(c));
        let in_range = |start, length| {
            _mm512_cmplt_epu16_mask(
                _mm512_sub_epi16(units, _mm512_set1_epi16(start)),
                _mm512_set1_epi16(length),
            )
        };
        let lower = in_range(0x61, 26) | (in_range(0xe0, 31) & !equal(0xf7));
        let mapped = _mm512_mask_sub_epi16(units, lower, units, _mm512_set1_epi16(0x20));
        let sharp = equal(SHARP_S as i16);
        // Each byte makes a pair of possible output units. Keep the
        // first unit, and also the second S for each sharp S. The tail
        // mask drops both slots of any padding byte.
        let keep = (_pdep_u64(u64::from(sharp), 0xaaaa_aaaa_aaaa_aaaa) | 0x5555_5555_5555_5555) & active;
        if WIDE {
            let mapped = _mm512_mask_set1_epi16(mapped, equal(MICRO_SIGN as i16), 0x039c);
            let mapped = _mm512_mask_set1_epi16(mapped, equal(Y_WITH_DIAERESIS as i16), 0x0178);
            if sharp == 0 && active == u64::MAX {
                // SAFETY: All 32 inputs produce exactly one u16 here.
                unsafe { _mm512_storeu_si512(output.add(offset * 2).cast(), mapped) };
                offset += 32;
                return;
            }
            let mapped = _mm512_mask_set1_epi16(mapped, sharp, b'S' as i16);
            let write = |pairs: __m256i, keep: u32, dst: *mut u8| {
                let units = _mm512_or_si512(_mm512_cvtepu16_epi32(pairs), _mm512_set1_epi32(0x0053_0000));
                let packed = _mm512_maskz_compress_epi16(keep, units);
                // SAFETY: Extracting the selected bits from the mask
                // itself gives one low bit per packed output unit.
                unsafe { _mm512_mask_storeu_epi16(dst.cast(), _pext_u32(keep, keep), packed) };
            };
            // SAFETY: Each half writes only its selected units and the
            // second half starts exactly where the first half ends.
            unsafe {
                write(_mm512_castsi512_si256(mapped), keep as u32, output.add(offset * 2));
                if keep >> 32 != 0 {
                    write(
                        _mm512_extracti64x4_epi64::<1>(mapped),
                        (keep >> 32) as u32,
                        output.add((offset + (keep as u32).count_ones() as usize) * 2),
                    );
                }
            }
        } else {
            let pairs = _mm512_mask_set1_epi16(mapped, sharp, 0x5353);
            let packed = _mm512_maskz_compress_epi8(keep, pairs);
            // SAFETY: Store only the selected bytes at the running offset.
            unsafe { _mm512_mask_storeu_epi8(output.add(offset).cast(), _pext_u64(keep, keep), packed) };
        }
        offset += keep.count_ones() as usize;
    };
    let (blocks, tail) = bytes.as_chunks::<32>();
    for block in blocks {
        // SAFETY: The unaligned load spans exactly one block.
        convert(unsafe { _mm256_loadu_si256(block.as_ptr().cast()) }, u64::MAX);
    }
    if !tail.is_empty() {
        // SAFETY: Only the remaining 1..31 bytes are active.
        let input = unsafe { _mm256_maskz_loadu_epi8((1u32 << tail.len()) - 1, tail.as_ptr().cast()) };
        convert(input, (1u64 << (tail.len() * 2)) - 1);
    }
}

/// Write a full block if no byte expands.
///
/// # Safety
///
/// `output` has room for 32 units, each two bytes if `WIDE`.
#[cfg(target_feature = "avx2")]
#[inline]
#[target_feature(enable = "avx2")]
pub(super) unsafe fn try_uppercase_32<const WIDE: bool>(block: &[u8; 32], output: *mut u8) -> bool {
    // SAFETY: The unaligned load spans exactly one block.
    let input = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
    let equal = |c| _mm256_cmpeq_epi8(input, _mm256_set1_epi8(c as i8));
    if _mm256_movemask_epi8(equal(SHARP_S)) != 0 {
        return false;
    }
    let in_range = |start: u8, len: i8| {
        _mm256_cmpgt_epi8(
            _mm256_set1_epi8(i8::MIN + len),
            _mm256_add_epi8(input, _mm256_set1_epi8(128u8.wrapping_sub(start) as i8)),
        )
    };
    let change = _mm256_or_si256(in_range(b'a', 26), _mm256_andnot_si256(equal(0xf7), in_range(0xe0, 31)));
    let mapped = _mm256_xor_si256(input, _mm256_and_si256(change, _mm256_set1_epi8(0x20)));
    if WIDE {
        let micro = equal(MICRO_SIGN);
        let diaeresis = equal(Y_WITH_DIAERESIS);
        let first = _mm256_blendv_epi8(mapped, _mm256_set1_epi8(0x9cu8 as i8), micro);
        let first = _mm256_blendv_epi8(first, _mm256_set1_epi8(0x78), diaeresis);
        let second = _mm256_or_si256(
            _mm256_and_si256(micro, _mm256_set1_epi8(3)),
            _mm256_and_si256(diaeresis, _mm256_set1_epi8(1)),
        );
        // Unpack operates within each 128-bit lane. Put
        // bytes 8..15 at the low end of the second lane.
        let low = _mm256_permute4x64_epi64::<0xd8>(first);
        let high = _mm256_permute4x64_epi64::<0xd8>(second);
        // SAFETY: Write two groups of 16 u16s.
        unsafe {
            _mm256_storeu_si256(output.cast(), _mm256_unpacklo_epi8(low, high));
            _mm256_storeu_si256(output.add(32).cast(), _mm256_unpackhi_epi8(low, high));
        }
    } else {
        // SAFETY: Write exactly 32 Latin-1 bytes.
        unsafe {
            _mm256_storeu_si256(output.cast(), mapped);
        }
    }
    true
}

#[inline]
#[target_feature(enable = "ssse3,sse4.1,popcnt")]
pub(super) fn uppercase_block<const WIDE: bool>(block: &[u8; 16]) -> ([__m128i; 2], usize, usize) {
    // SAFETY: The unaligned load spans exactly one block.
    let input = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
    let sharp = _mm_cmpeq_epi8(input, _mm_set1_epi8(SHARP_S as i8));
    let mask = _mm_movemask_epi8(sharp);
    let mut mapped = map_latin1_block::<true>(input);
    let (consumed, produced) = if mask == 0 {
        (16, 16)
    } else {
        let letters = _mm_blendv_epi8(mapped, _mm_set1_epi8(b'S' as i8), sharp);
        let pairs = _mm_unpacklo_epi8(letters, letters);
        let order = &TWO[usize::from(mask as u8)];
        // SAFETY: Each set of shuffle indices contains 16 bytes.
        mapped = _mm_shuffle_epi8(pairs, unsafe { _mm_loadu_si128(order.as_ptr().cast()) });
        (8, 8 + (mask as u8).count_ones() as usize)
    };
    let pair = if WIDE {
        let micro = _mm_cmpeq_epi8(mapped, _mm_set1_epi8(MICRO_SIGN as i8));
        let diaeresis = _mm_cmpeq_epi8(mapped, _mm_set1_epi8(-1));
        // Split U+039C and U+0178 into low and high bytes before interleaving.
        let first = _mm_blendv_epi8(mapped, _mm_set1_epi8(0x9cu8 as i8), micro);
        let first = _mm_blendv_epi8(first, _mm_set1_epi8(0x78), diaeresis);
        let second = _mm_or_si128(
            _mm_and_si128(micro, _mm_set1_epi8(3)),
            _mm_and_si128(diaeresis, _mm_set1_epi8(1)),
        );
        [_mm_unpacklo_epi8(first, second), _mm_unpackhi_epi8(first, second)]
    } else {
        [mapped, _mm_setzero_si128()]
    };
    (pair, consumed, produced)
}
