/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AVX2 UTF-8 conversion and replacement of unpaired surrogates.

use super::sse::{encode_tail, pack};
use crate::utf16_pack::x86::{pack_bytes_avx, pack_bytes_avx2};
use core::mem::MaybeUninit;
use std::arch::x86_64::*;

#[inline]
#[target_feature(enable = "avx2,popcnt")]
pub(super) fn count_surrogate_pairs(input: &[u16]) -> usize {
    let (blocks, tail) = input.as_chunks::<32>();
    let masks = |block: &[u16; 32], previous| {
        let tags = surrogate_tags(block.first_chunk().unwrap(), block.last_chunk().unwrap());
        let high = _mm256_cmpeq_epi8(tags, _mm256_set1_epi8(0x36));
        let low = _mm256_cmpeq_epi8(tags, _mm256_set1_epi8(0x37));
        // Shift the high mask by one across both 128-bit lanes.
        let before = _mm256_permute2x128_si256::<0x21>(previous, high);
        let pairs = _mm256_and_si256(_mm256_alignr_epi8::<15>(high, before), low);
        (high, _mm256_movemask_epi8(pairs) as u32)
    };
    let mut previous = _mm256_setzero_si256();
    let mut count = 0;
    for block in blocks {
        let (high, mask) = masks(block, previous);
        previous = high;
        count += mask.count_ones() as usize;
    }
    if !tail.is_empty() {
        // The overlap supplies the previous unit for the first new lane.
        let (_, mask) = masks(input.last_chunk().unwrap(), previous);
        count += (mask >> (32 - tail.len())).count_ones() as usize;
    }
    count
}

#[inline]
#[target_feature(enable = "avx2")]
fn surrogate_tags(first: &[u16; 16], second: &[u16; 16]) -> __m256i {
    // SAFETY: Each array contains one full vector of code units.
    let first = unsafe { _mm256_loadu_si256(first.as_ptr().cast()) };
    let second = unsafe { _mm256_loadu_si256(second.as_ptr().cast()) };
    _mm256_permute4x64_epi64::<0xd8>(_mm256_packus_epi16(
        _mm256_srli_epi16::<10>(first),
        _mm256_srli_epi16::<10>(second),
    ))
}

#[inline]
#[target_feature(enable = "avx2")]
pub(super) fn surrogate_masks(first: &[u16; 16], second: &[u16; 16]) -> (u32, u32) {
    let tags = surrogate_tags(first, second);
    let mask = |tag| _mm256_movemask_epi8(_mm256_cmpeq_epi8(tags, _mm256_set1_epi8(tag))) as u32;
    (mask(0x36), mask(0x37))
}

#[inline]
#[target_feature(enable = "avx2")]
pub(super) fn repair(units: &[u16], dest: &mut [MaybeUninit<u16>]) {
    super::scan::repair_blocks::<16>(
        units,
        dest,
        |first, second| surrogate_masks(first, second),
        |input, mask| {
            let bits = _mm256_set1_epi16(mask as i16);
            let indices = _mm256_setr_epi16(
                1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, -32768,
            );
            let good = _mm256_cmpeq_epi16(_mm256_and_si256(bits, indices), _mm256_setzero_si256());
            // SAFETY: The input array and vector are the same size, with no padding.
            let vector = unsafe { _mm256_loadu_si256(input.as_ptr().cast()) };
            let filtered = _mm256_blendv_epi8(_mm256_set1_epi16(0xfffdu16 as i16), vector, good);
            unsafe { core::mem::transmute::<_, [u16; 16]>(filtered) }
        },
    );
}

#[target_feature(enable = "avx2")]
pub(super) fn count_non_ascii(blocks: &[[u8; 32]]) -> usize {
    let zero = _mm256_setzero_si256();
    let mut total = zero;
    // Accumulate in byte lanes. Reduce them to u64 before they can wrap.
    for chunk in blocks.chunks(128) {
        let mut hi = zero;
        for block in chunk {
            // SAFETY: Each block contains 32 bytes.
            let bytes = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
            hi = _mm256_sub_epi8(hi, _mm256_cmpgt_epi8(zero, bytes));
        }
        total = _mm256_add_epi64(total, _mm256_sad_epu8(hi, zero));
    }
    // SAFETY: Both representations occupy 32 bytes with no padding.
    let counts: [u64; 4] = unsafe { std::mem::transmute(total) };
    counts.iter().sum::<u64>() as usize
}

/// # Safety
///
/// `units` must be well-formed and `output` must have room for its UTF-8 encoding.
#[target_feature(enable = "avx2,popcnt")]
pub(super) unsafe fn encode(units: &[u16], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut dest = output.as_mut_ptr().cast::<u8>();
    let mut offset = 0;
    // SAFETY: Process 16 units and leave at least 12 units for the SSE
    // tail. Each packed group of four units contributes at least four
    // bytes, so all 16-byte stores below are in bounds, including any
    // excess bytes that will be overwritten by the next group.
    while units.len() - offset >= 28 {
        let input = unsafe { _mm256_loadu_si256(units.as_ptr().add(offset).cast()) };
        let narrow = || pack_bytes_avx(_mm256_castsi256_si128(input), _mm256_extracti128_si256::<1>(input));
        if _mm256_testz_si256(input, _mm256_set1_epi16(-128)) != 0 {
            unsafe {
                _mm_storeu_si128(dest.cast(), narrow());
                dest = dest.add(16);
            }
            // SAFETY: After the first 16, read two more full vectors.
            // If all lanes fit in ASCII, write exactly 32 bytes.
            while units.len() - offset >= 48 {
                let after = unsafe { units.as_ptr().add(offset + 16) };
                let a = unsafe { _mm256_loadu_si256(after.cast()) };
                let b = unsafe { _mm256_loadu_si256(after.add(16).cast()) };
                if _mm256_testz_si256(_mm256_or_si256(a, b), _mm256_set1_epi16(-128)) == 0 {
                    break;
                }
                let narrowed = _mm256_permute4x64_epi64::<0xd8>(pack_bytes_avx2(a, b));
                unsafe {
                    _mm256_storeu_si256(dest.cast(), narrowed);
                    dest = dest.add(32);
                }
                offset += 32;
            }
        } else if _mm256_testz_si256(input, _mm256_set1_epi16(-2048)) != 0 {
            let mask = _mm_movemask_epi8(narrow());
            let first = _mm256_srli_epi16::<6>(input);
            let last = _mm256_slli_epi16::<8>(input);
            let bits = _mm256_and_si256(_mm256_or_si256(first, last), _mm256_set1_epi16(0x3f1f));
            let payload = _mm256_or_si256(bits, _mm256_set1_epi16(0x80c0u16 as i16));
            let non_ascii = _mm256_cmpgt_epi16(input, _mm256_set1_epi16(0x7f));
            let bytes = _mm256_blendv_epi8(input, payload, non_ascii);
            let (left, left_length) = pack::<false>(_mm256_castsi256_si128(bytes), mask as u8);
            let (right, _) = pack::<false>(_mm256_extracti128_si256::<1>(bytes), (mask >> 8) as u8);
            unsafe {
                _mm_storeu_si128(dest.cast(), left);
                _mm_storeu_si128(dest.add(left_length).cast(), right);
                dest = dest.add(16 + mask.count_ones() as usize);
            }
        } else {
            let zero = _mm256_setzero_si256();
            let top = _mm256_and_si256(input, _mm256_set1_epi16(-2048));
            let small = _mm256_cmpeq_epi16(top, zero);
            let surrogate = _mm256_cmpeq_epi16(top, _mm256_set1_epi16(0xd800u16 as i16));
            let short = _mm256_or_si256(small, surrogate);
            let last = _mm256_slli_epi16::<8>(input);
            let first = _mm256_and_si256(_mm256_srli_epi16::<6>(input), _mm256_set1_epi16(63));
            let bits = _mm256_or_si256(_mm256_and_si256(last, _mm256_set1_epi16(0x3f00)), first);
            let mut payload = _mm256_or_si256(bits, _mm256_set1_epi16(0x8080u16 as i16));
            let prefix = _mm256_or_si256(_mm256_srli_epi16::<12>(input), _mm256_set1_epi16(0xe0));
            let ascii = _mm256_cmpeq_epi16(_mm256_and_si256(input, _mm256_set1_epi16(-128)), zero);
            // When all short lanes are ASCII, the two presence bits
            // are identical. Skip two-byte and surrogate handling.
            let maskbits = if _mm256_testc_si256(ascii, short) != 0 {
                payload = _mm256_blendv_epi8(payload, input, ascii);
                short
            } else {
                let base = _mm256_and_si256(small, _mm256_set1_epi16(0x40));
                payload = _mm256_blendv_epi8(_mm256_or_si256(payload, base), input, ascii);
                if _mm256_movemask_epi8(surrogate) != 0 {
                    // SAFETY: A low surrogate needs two bits from the previous
                    // unit. Shift the first block instead of reading before it.
                    let before = if offset != 0 {
                        unsafe { _mm256_loadu_si256(units.as_ptr().add(offset - 1).cast()) }
                    } else {
                        _mm256_alignr_epi8::<14>(input, _mm256_permute2x128_si256::<0x08>(input, input))
                    };
                    let low = _mm256_cmpeq_epi16(_mm256_srli_epi16::<10>(input), _mm256_set1_epi16(0x37));
                    let top = _mm256_add_epi16(input, _mm256_set1_epi16(64));
                    let fields = _mm256_or_si256(_mm256_srli_epi16::<8>(top), _mm256_slli_epi16::<6>(top));
                    let head = _mm256_or_si256(
                        _mm256_and_si256(fields, _mm256_set1_epi16(0x3f07)),
                        _mm256_set1_epi16(0x80f0u16 as i16),
                    );
                    let tail = _mm256_or_si256(
                        _mm256_andnot_si256(_mm256_set1_epi16(0x30), payload),
                        _mm256_and_si256(_mm256_set1_epi16(0x30), _mm256_slli_epi16::<4>(before)),
                    );
                    payload = _mm256_blendv_epi8(payload, _mm256_blendv_epi8(head, tail, low), surrogate);
                }
                // One bit for the second output byte, another for the
                // optional three-byte prefix. Every surrogate emits two.
                _mm256_blendv_epi8(ascii, short, _mm256_set1_epi16(-256))
            };
            let mask = _mm256_movemask_epi8(_mm256_andnot_si256(maskbits, _mm256_set1_epi8(-128))) as u32;
            let even = _mm256_unpacklo_epi16(payload, prefix);
            let odd = _mm256_unpackhi_epi16(payload, prefix);
            if mask == u32::MAX {
                let (a, _) = pack::<true>(_mm256_castsi256_si128(even), 0xff);
                let (b, _) = pack::<true>(_mm256_castsi256_si128(odd), 0xff);
                let (c, _) = pack::<true>(_mm256_extracti128_si256::<1>(even), 0xff);
                let (d, _) = pack::<true>(_mm256_extracti128_si256::<1>(odd), 0xff);
                unsafe {
                    _mm_storeu_si128(dest.cast(), a);
                    _mm_storeu_si128(dest.add(12).cast(), b);
                    _mm_storeu_si128(dest.add(24).cast(), c);
                    _mm_storeu_si128(dest.add(36).cast(), d);
                    dest = dest.add(48);
                }
                offset += 16;
                continue;
            }
            let (a, first_len) = pack::<true>(_mm256_castsi256_si128(even), mask as u8);
            let (b, _) = pack::<true>(_mm256_castsi256_si128(odd), (mask >> 8) as u8);
            let (c, _) = pack::<true>(_mm256_extracti128_si256::<1>(even), (mask >> 16) as u8);
            let (d, _) = pack::<true>(_mm256_extracti128_si256::<1>(odd), (mask >> 24) as u8);
            unsafe {
                _mm_storeu_si128(dest.cast(), a);
                _mm_storeu_si128(dest.add(first_len).cast(), b);
                _mm_storeu_si128(dest.add(8 + (mask & 0xffff).count_ones() as usize).cast(), c);
                _mm_storeu_si128(dest.add(12 + (mask & 0xff_ffff).count_ones() as usize).cast(), d);
                dest = dest.add(16 + mask.count_ones() as usize);
            }
        }
        offset += 16;
    }
    // SAFETY: dest advanced within output by the encoded length of
    // units[..offset]. The remaining space holds the rest of the text.
    let written = unsafe { dest.offset_from_unsigned(output.as_ptr().cast()) };
    written + unsafe { encode_tail(units, &mut output[written..], offset) }
}
