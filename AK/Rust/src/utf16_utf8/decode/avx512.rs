/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each byte is one potential UTF-16 output lane. Compress the upper
//! and lower bytes separately and interleave them immediately before storing.

use super::super::avx512::interleave_indices;
use super::{Shape, UNITS_PER_BYTE};
use core::arch::x86_64::*;
use core::mem::MaybeUninit;

#[target_feature(enable = "avx512bw")]
fn visit(bytes: &[u8], mut consume: impl FnMut(__m512i, u64) -> bool) -> bool {
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        // SAFETY: Each block contains 64 bytes.
        if !consume(unsafe { _mm512_loadu_si512(block.as_ptr().cast()) }, u64::MAX) {
            return false;
        }
    }
    if !tail.is_empty() {
        let active = (1u64 << tail.len()) - 1;
        // SAFETY: Only read the active tail bytes.
        return consume(unsafe { _mm512_maskz_loadu_epi8(active, tail.as_ptr().cast()) }, active);
    }
    true
}

#[target_feature(enable = "avx512bw,avx512vbmi")]
pub(super) fn analyze(text: &[u8]) -> Shape {
    if text.len() <= 64 {
        let mask = if text.len() == 64 {
            u64::MAX
        } else {
            (1u64 << text.len()) - 1
        };
        // SAFETY: The mask covers exactly the input.
        let bytes = unsafe { _mm512_maskz_loadu_epi8(mask, text.as_ptr().cast()) };
        let continuation = _mm512_cmplt_epi8_mask(bytes, _mm512_set1_epi8(0xc0u8 as i8));
        let supplementary = _mm512_cmpge_epu8_mask(bytes, _mm512_set1_epi8(0xf0u8 as i8));
        let length = text.len() - continuation.count_ones() as usize + supplementary.count_ones() as usize;
        return Shape::new(text.len(), length, false, |limit| {
            _mm512_cmpgt_epu8_mask(bytes, _mm512_set1_epi8(limit as i8)) != 0
        });
    }
    // Each high six-bit pattern determines a byte's contribution to
    // the length and whether a lead rules out Latin-1 or two-byte runs.
    const WIDE: u8 = 0x20;
    const LONGER_THAN_TWO: u8 = 0x40;
    const CATEGORIES: [u8; 64] = {
        let mut table = [0; 64];
        let mut index = 0;
        while index < 64 {
            let count = UNITS_PER_BYTE[index >> 2];
            let first = index as u8 * 4;
            let flag = if first > super::LAST_TWO_BYTE_LEAD {
                WIDE | LONGER_THAN_TWO
            } else if first > super::LAST_LATIN1_LEAD {
                WIDE
            } else {
                0
            };
            table[index] = count | flag;
            index += 1;
        }
        table
    };
    let mut flags = _mm512_setzero_si512();
    let mut total = _mm512_setzero_si512();
    let (blocks, tail) = text.as_chunks::<64>();
    // SAFETY: The lookup table is one full vector.
    let table = unsafe { _mm512_loadu_si512(CATEGORIES.as_ptr().cast()) };
    let mut classify = |bytes, active| {
        // VPERMB ignores the upper two bits of each index. A word
        // shift leaves the desired six bits in each byte.
        let lanes = _mm512_maskz_permutexvar_epi8(active, _mm512_srli_epi16::<2>(bytes), table);
        flags = _mm512_or_si512(flags, lanes);
        lanes
    };
    let mut accumulate = |counts| {
        // At most eight blocks contribute two units each per lane.
        // The flags may wrap, but never affect the low five bits.
        let lengths = _mm512_and_si512(counts, _mm512_set1_epi8(31));
        total = _mm512_add_epi64(total, _mm512_sad_epu8(lengths, _mm512_setzero_si512()));
    };
    let (batches, remainder) = blocks.as_chunks::<8>();
    for group in batches {
        let mut counts = _mm512_setzero_si512();
        for block in group {
            // SAFETY: Each block contains 64 bytes.
            counts = _mm512_add_epi8(
                counts,
                classify(unsafe { _mm512_loadu_si512(block.as_ptr().cast()) }, u64::MAX),
            );
        }
        accumulate(counts);
    }
    let mut counts = _mm512_setzero_si512();
    for block in remainder {
        // SAFETY: Each block contains 64 bytes.
        counts = _mm512_add_epi8(
            counts,
            classify(unsafe { _mm512_loadu_si512(block.as_ptr().cast()) }, u64::MAX),
        );
    }
    if !tail.is_empty() {
        let active = (1u64 << tail.len()) - 1;
        // SAFETY: Only read the active tail bytes.
        let bytes = unsafe { _mm512_maskz_loadu_epi8(active, tail.as_ptr().cast()) };
        counts = _mm512_add_epi8(counts, classify(bytes, active));
    }
    accumulate(counts);
    let all_pairs = _mm512_test_epi8_mask(flags, _mm512_set1_epi8(1)) == 0;
    let length = _mm512_reduce_add_epi64(total) as usize;
    Shape::new(text.len(), length, all_pairs, |limit| {
        let bit = match limit {
            super::LAST_LATIN1_LEAD => WIDE,
            super::LAST_TWO_BYTE_LEAD => LONGER_THAN_TWO,
            _ => unreachable!(),
        };
        _mm512_test_epi8_mask(flags, _mm512_set1_epi8(bit as i8)) != 0
    })
}

/// # Safety
///
/// The input must be valid UTF-8 representing only Latin-1 characters.
/// The output must have room for one byte per character.
#[target_feature(enable = "avx512bw,avx512vbmi2")]
pub(super) unsafe fn decode_latin1(text: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut carry = 0;
    let mut offset = 0;
    visit(text, |bytes, active| {
        if _mm512_movepi8_mask(bytes) == 0 {
            let count = active.count_ones() as usize;
            debug_assert!(offset + count <= output.len());
            // SAFETY: Each active ASCII byte produces one output byte.
            unsafe {
                _mm512_mask_storeu_epi8(output.as_mut_ptr().add(offset).cast(), active, bytes);
            }
            offset += count;
            return true;
        }
        // C2 leaves the continuation byte unchanged. C3 adds 0x40
        // to it, possibly across a vector boundary.
        let leads = _mm512_cmpge_epu8_mask(bytes, _mm512_set1_epi8(0xc2u8 as i8));
        let upper = _mm512_cmpeq_epi8_mask(bytes, _mm512_set1_epi8(0xc3u8 as i8));
        let decoded = _mm512_mask_add_epi8(bytes, (upper << 1) | carry, bytes, _mm512_set1_epi8(0x40));
        carry = upper >> 63;
        let keep = active & !leads;
        let packed = _mm512_maskz_compress_epi8(keep, decoded);
        let length = keep.count_ones() as usize;
        debug_assert!(offset + length <= output.len());
        // SAFETY: Keep one byte per complete character. Both a full
        // block and the nonempty final block end at least one character.
        unsafe {
            _mm512_mask_storeu_epi8(
                output.as_mut_ptr().add(offset).cast(),
                u64::MAX >> (64 - length),
                packed,
            );
        }
        offset += length;
        true
    });
    offset
}

const fn lookbehind(distance: u8) -> [u8; 64] {
    let mut order = [0; 64];
    let mut i = 0;
    while i < 64 {
        order[i] = 64 - distance + i as u8;
        i += 1;
    }
    order
}

#[target_feature(enable = "avx512bw,avx512vbmi")]
#[inline]
fn valid_block<const ALLOW_SURROGATES: bool>(previous: __m512i, bytes: __m512i) -> bool {
    let before = |offset| _mm512_permutex2var_epi8(previous, offset, bytes);
    // SAFETY: Each constant index vector has 64 bytes.
    let one = before(unsafe { _mm512_loadu_si512(lookbehind(1).as_ptr().cast()) });
    let two = before(unsafe { _mm512_loadu_si512(lookbehind(2).as_ptr().cast()) });
    let three = before(unsafe { _mm512_loadu_si512(lookbehind(3).as_ptr().cast()) });
    let tables = const { super::checked::block::pair_tables(ALLOW_SURROGATES) };
    // SAFETY: Each row of the classifier has exactly 16 entries.
    let table = |i: usize| _mm512_broadcast_i32x4(unsafe { _mm_loadu_si128(tables[i].as_ptr().cast()) });
    let high = |v| _mm512_and_si512(_mm512_srli_epi16::<4>(v), _mm512_set1_epi8(15));
    let a = _mm512_shuffle_epi8(table(0), high(one));
    let b = _mm512_permutexvar_epi8(one, table(1));
    let c = _mm512_shuffle_epi8(table(2), high(bytes));
    let conditions = _mm512_ternarylogic_epi32::<0x80>(a, b, c);
    let from_three = _mm512_subs_epu8(two, _mm512_set1_epi8(0x60));
    let from_four = _mm512_subs_epu8(three, _mm512_set1_epi8(0x70));
    let pair = _mm512_and_si512(_mm512_or_si512(from_three, from_four), _mm512_set1_epi8(-128));
    _mm512_cmpneq_epi8_mask(conditions, pair) == 0
}

#[target_feature(enable = "avx512bw,avx512vbmi")]
pub(super) fn validate<const ALLOW_SURROGATES: bool>(input: &[u8]) -> bool {
    let mut previous = _mm512_setzero_si512();
    visit(input, |bytes, _| {
        // No sequence spans more than four bytes. Only retain the last
        // eight, so a non-ASCII prefix cannot force another full check.
        if _mm512_movepi8_mask(_mm512_or_si512(previous, bytes)) == 0 {
            return true;
        }
        let valid = valid_block::<ALLOW_SURROGATES>(previous, bytes);
        previous = _mm512_maskz_mov_epi64(0x80, bytes);
        valid
    }) && super::checked::block::complete::<64>(input)
}

#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2")]
#[inline]
pub(super) fn checked_utf16<const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    assert!(input.len() <= output.len());
    // SAFETY: At most one code unit is emitted per input byte.
    unsafe { decode::<true, ALLOW_SURROGATES>(input, output) }
}

/// # Safety
///
/// The input must be valid UTF-8 or WTF-8. The output must hold its
/// full UTF-16 encoding.
#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2")]
pub(super) unsafe fn decode_utf16(text: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    // SAFETY: The input is valid and the caller guarantees enough capacity.
    unsafe { decode::<false, true>(text, output) }.unwrap()
}

// With CHECK, the destination has one unit per input byte, so a
// malformed sequence can never overrun it. Without CHECK, validation
// and the exact size come from the caller.
#[target_feature(enable = "avx512bw,avx512vbmi,avx512vbmi2")]
#[inline(never)]
unsafe fn decode<const CHECK: bool, const ALLOW_SURROGATES: bool>(
    input: &[u8],
    output: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    let mut previous = _mm512_setzero_si512();
    let mut written = 0;
    if CHECK && input.len() >= 256 && input[0].is_ascii() {
        // Skip the shuffle tables for ASCII and widen whole cache lines.
        for (bytes, units) in input.as_chunks::<128>().0.iter().zip(output.as_chunks_mut::<128>().0) {
            if !bytes.iter().fold(true, |ascii, byte| ascii & byte.is_ascii()) {
                break;
            }
            for (&byte, unit) in bytes.iter().zip(units) {
                unit.write(u16::from(byte));
            }
            written += 128;
        }
        if written == input.len() {
            return Some(written);
        }
    }
    let success = visit(&input[written..], |bytes, active| {
        // A pending sequence can cross the start of an ASCII block.
        let check = if CHECK { _mm512_or_si512(previous, bytes) } else { bytes };
        if _mm512_movepi8_mask(check) == 0 {
            // The checked path already knows the saved bytes are
            // all ASCII. No pending continuation can depend on them.
            if !CHECK {
                previous = _mm512_setzero_si512();
            }
            if active == u64::MAX {
                debug_assert!(written + 64 <= output.len());
                // SAFETY: All 64 ASCII bytes expand to one unit apiece.
                unsafe {
                    let data = output.as_mut_ptr().add(written);
                    _mm512_storeu_si512(data.cast(), _mm512_cvtepu8_epi16(_mm512_castsi512_si256(bytes)));
                    _mm512_storeu_si512(
                        data.add(32).cast(),
                        _mm512_cvtepu8_epi16(_mm512_extracti64x4_epi64::<1>(bytes)),
                    );
                }
                written += 64;
                return true;
            }
            let length = active.count_ones() as usize;
            debug_assert!(written + length <= output.len());
            // SAFETY: Only store units corresponding to active ASCII bytes.
            unsafe {
                let data = output.as_mut_ptr().add(written);
                _mm512_mask_storeu_epi16(
                    data.cast(),
                    active as u32,
                    _mm512_cvtepu8_epi16(_mm512_castsi512_si256(bytes)),
                );
                if length > 32 {
                    _mm512_mask_storeu_epi16(
                        data.add(32).cast(),
                        (active >> 32) as u32,
                        _mm512_cvtepu8_epi16(_mm512_extracti64x4_epi64::<1>(bytes)),
                    );
                }
            }
            written += length;
            return true;
        }
        if CHECK && !valid_block::<ALLOW_SURROGATES>(previous, bytes) {
            return false;
        }
        // SAFETY: Each constant index vector below has 64 bytes.
        let before = |offset| _mm512_permutex2var_epi8(previous, offset, bytes);
        let ascii = !_mm512_movepi8_mask(bytes);
        let back_one = before(unsafe { _mm512_loadu_si512(lookbehind(1).as_ptr().cast()) });
        let mut low_byte =
            _mm512_ternarylogic_epi64::<0xca>(_mm512_set1_epi8(0x3f), bytes, _mm512_slli_epi16::<6>(back_one));
        low_byte = _mm512_mask_mov_epi8(low_byte, ascii, bytes);
        let mut high_byte = _mm512_and_si512(_mm512_srli_epi16::<2>(back_one), _mm512_set1_epi8(0xf));
        let mut keep = active & _mm512_cmplt_epu8_mask(bytes, _mm512_set1_epi8(0xc0u8 as i8));
        if _mm512_cmpge_epu8_mask(_mm512_max_epu8(bytes, previous), _mm512_set1_epi8(0xe0u8 as i8)) != 0 {
            keep &= _mm512_cmplt_epu8_mask(back_one, _mm512_set1_epi8(0xe0u8 as i8));
            let back_two = before(unsafe { _mm512_loadu_si512(lookbehind(2).as_ptr().cast()) });
            let back_three = before(unsafe { _mm512_loadu_si512(lookbehind(3).as_ptr().cast()) });
            let triple = _mm512_cmpge_epu8_mask(back_two, _mm512_set1_epi8(0xe0u8 as i8));
            let high_surrogate = _mm512_cmpge_epu8_mask(back_two, _mm512_set1_epi8(0xf0u8 as i8));
            let low_surrogate = _mm512_cmpge_epu8_mask(back_three, _mm512_set1_epi8(0xf0u8 as i8));
            let high_byte_three =
                _mm512_ternarylogic_epi64::<0xca>(_mm512_set1_epi8(0xf), high_byte, _mm512_slli_epi16::<4>(back_two));
            high_byte = _mm512_mask_mov_epi8(high_byte, triple, high_byte_three);
            if high_surrogate | low_surrogate != 0 {
                high_byte = _mm512_mask_mov_epi8(
                    high_byte,
                    low_surrogate,
                    _mm512_or_si512(high_byte, _mm512_set1_epi8(0xdcu8 as i8)),
                );
                let surrogate_low_byte = _mm512_ternarylogic_epi64::<0xca>(
                    _mm512_set1_epi8(3),
                    _mm512_srli_epi16::<4>(bytes),
                    _mm512_slli_epi16::<2>(back_one),
                );
                low_byte = _mm512_mask_add_epi8(
                    low_byte,
                    high_surrogate,
                    surrogate_low_byte,
                    _mm512_set1_epi8(0xc0u8 as i8),
                );
                let adjustment = _mm512_cmpge_epu8_mask(back_one, _mm512_set1_epi8(0x90u8 as i8));
                let value = _mm512_mask_add_epi8(back_two, adjustment, back_two, _mm512_set1_epi8(1));
                high_byte =
                    _mm512_mask_add_epi8(high_byte, high_surrogate, value, _mm512_set1_epi8((0xd7 - 0xf0) as i8));
            }
        }
        previous = _mm512_maskz_mov_epi64(0x80, bytes);
        let length = keep.count_ones() as usize;
        debug_assert_ne!(length, 0);
        high_byte = _mm512_maskz_mov_epi8(!ascii, high_byte);
        let low_byte = _mm512_maskz_compress_epi8(keep, low_byte);
        let high_byte = _mm512_maskz_compress_epi8(keep, high_byte);
        let first = _mm512_permutex2var_epi8(
            low_byte,
            unsafe { _mm512_loadu_si512(interleave_indices(0).as_ptr().cast()) },
            high_byte,
        );
        debug_assert!(written + length <= output.len());
        // SAFETY: Write exactly the retained units, using a full store
        // only if there are more than 32. The index vector has 64 bytes.
        unsafe {
            if length > 32 {
                _mm512_storeu_si512(output.as_mut_ptr().add(written).cast(), first);
                let second = _mm512_permutex2var_epi8(
                    low_byte,
                    _mm512_loadu_si512(interleave_indices(32).as_ptr().cast()),
                    high_byte,
                );
                _mm512_mask_storeu_epi16(
                    output.as_mut_ptr().add(written + 32).cast(),
                    u32::MAX >> (64 - length),
                    second,
                );
            } else {
                _mm512_mask_storeu_epi16(
                    output.as_mut_ptr().add(written).cast(),
                    u32::MAX >> (32 - length),
                    first,
                );
            }
        }
        written += length;
        true
    });
    (success && (!CHECK || super::checked::block::complete::<64>(input))).then_some(written)
}
