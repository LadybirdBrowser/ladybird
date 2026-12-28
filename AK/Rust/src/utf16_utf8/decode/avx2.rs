/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Process 32 input bytes at a time. Decoding hands the remainder to
//! SSE with the last 16 input bytes for lookbehind. Validation uses
//! an overlapping final block and never needs to switch vector widths.

use super::{PACK, UNITS_AND_BMP};
use core::arch::x86_64::*;
use core::mem::MaybeUninit;

#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn validate<const ALLOW_SURROGATES: bool>(input: &[u8]) -> bool {
    let (blocks, tail) = input.as_chunks::<32>();
    let tables = const { super::checked::block::pair_tables(ALLOW_SURROGATES) };
    // SAFETY: Each row of the classifier has exactly 16 entries.
    let table = |i: usize| _mm256_broadcastsi128_si256(unsafe { _mm_loadu_si128(tables[i].as_ptr().cast()) });
    let mask = _mm256_set1_epi8(15);
    let high = |v| _mm256_and_si256(_mm256_srli_epi16::<4>(v), mask);
    let mut previous = _mm256_setzero_si256();
    let mut invalid = previous;

    let pending = |previous| {
        _mm256_subs_epu8(
            previous,
            _mm256_set_epi32(super::checked::block::MAX_COMPLETE, -1, -1, -1, -1, -1, -1, -1),
        )
    };
    let check = |previous, bytes, invalid| {
        let align = _mm256_permute2x128_si256::<0x21>(previous, bytes);
        let one = _mm256_alignr_epi8::<15>(bytes, align);
        let two = _mm256_alignr_epi8::<14>(bytes, align);
        let three = _mm256_alignr_epi8::<13>(bytes, align);
        let a = _mm256_shuffle_epi8(table(0), high(one));
        let b = _mm256_shuffle_epi8(table(1), _mm256_and_si256(one, mask));
        let c = _mm256_shuffle_epi8(table(2), high(bytes));
        let conditions = _mm256_and_si256(_mm256_and_si256(a, b), c);
        let from_three = _mm256_subs_epu8(two, _mm256_set1_epi8(0x60));
        let from_four = _mm256_subs_epu8(three, _mm256_set1_epi8(0x70));
        let pair = _mm256_and_si256(_mm256_or_si256(from_three, from_four), _mm256_set1_epi8(-128));
        let errors = _mm256_xor_si256(conditions, pair);

        _mm256_or_si256(invalid, errors)
    };
    // ASCII cannot complete a sequence started in the previous batch.
    let (batches, blocks) = blocks.as_chunks::<2>();

    for batch in batches {
        if batch.as_flattened().iter().fold(true, |ascii, b| ascii & b.is_ascii()) {
            invalid = _mm256_or_si256(invalid, pending(previous));
            previous = _mm256_setzero_si256();
            continue;
        }

        for block in batch {
            // SAFETY: Each block contains a full vector.
            let bytes = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
            invalid = check(previous, bytes, invalid);
            previous = bytes;
        }
    }
    let finish = |previous, bytes, invalid| {
        if _mm256_movemask_epi8(bytes) == 0 {
            _mm256_or_si256(invalid, pending(previous))
        } else {
            check(previous, bytes, invalid)
        }
    };
    for block in blocks {
        // SAFETY: The block is 32 bytes long.
        let bytes = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
        invalid = finish(previous, bytes, invalid);
        previous = bytes;
    }
    if !tail.is_empty() {
        let last = input.last_chunk::<64>().unwrap();
        // SAFETY: Both halves of this window hold 32 bytes. Checking the
        // overlap again needs only the last three bytes of the first half.
        unsafe {
            previous = _mm256_loadu_si256(last.as_ptr().cast());
            let bytes = _mm256_loadu_si256(last.as_ptr().add(32).cast());
            invalid = finish(previous, bytes, invalid);
            previous = bytes;
        }
    }
    invalid = _mm256_or_si256(invalid, pending(previous));
    _mm256_testz_si256(invalid, invalid) != 0
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn analyze(blocks: &[[u8; 16]]) -> (usize, __m128i, __m128i) {
    let (pairs, _) = blocks.as_chunks::<2>();
    let mut total = _mm256_setzero_si256();
    let mut max = _mm256_setzero_si256();
    let mut widths = _mm256_setzero_si256();
    // SAFETY: There are 16 entries, one for each high nibble.
    let table = unsafe { _mm_loadu_si128(UNITS_AND_BMP.as_ptr().cast()) };
    let mut classify = |block: &[[u8; 16]; 2]| {
        // SAFETY: Each block contains a full vector.
        let bytes = unsafe { _mm256_loadu_si256(block.as_ptr().cast()) };
        let index = _mm256_and_si256(_mm256_srli_epi16::<4>(bytes), _mm256_set1_epi8(15));
        max = _mm256_max_epu8(max, bytes);
        _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(table), index)
    };
    let mut accumulate = |counts| {
        let lengths = _mm256_and_si256(counts, _mm256_set1_epi8(15));
        widths = _mm256_or_si256(widths, counts);
        total = _mm256_add_epi64(total, _mm256_sad_epu8(lengths, _mm256_setzero_si256()));
    };
    let (batches, remainder) = pairs.as_chunks::<7>();
    for group in batches {
        let mut counts = _mm256_setzero_si256();
        for block in group {
            counts = _mm256_add_epi8(counts, classify(block));
        }
        accumulate(counts);
    }
    let mut counts = _mm256_setzero_si256();
    for block in remainder {
        counts = _mm256_add_epi8(counts, classify(block));
    }
    accumulate(counts);
    let count = _mm_add_epi64(_mm256_castsi256_si128(total), _mm256_extracti128_si256::<1>(total));
    let max = _mm_max_epu8(_mm256_castsi256_si128(max), _mm256_extracti128_si256::<1>(max));
    let widths = _mm_or_si128(_mm256_castsi256_si128(widths), _mm256_extracti128_si256::<1>(widths));
    (
        (_mm_cvtsi128_si64(count) + _mm_extract_epi64::<1>(count)) as usize,
        max,
        widths,
    )
}

/// # Safety
///
/// The input must be representable in Latin-1 and the output
/// must have room for one byte per character.
/// `tail` continues a valid UTF-8 or WTF-8 string. If it begins inside
/// a sequence, `before` must end with the preceding bytes of
/// that sequence.
#[target_feature(enable = "avx2,popcnt")]
pub(super) unsafe fn decode_latin1(
    mut tail: &[u8],
    output: &mut [MaybeUninit<u8>],
    before: __m128i,
) -> (usize, usize, __m128i) {
    let mut previous = _mm256_inserti128_si256::<1>(_mm256_setzero_si256(), before);
    let mut written = 0;
    let length = tail.len();
    // SAFETY: Load 32 bytes. With at least eight input bytes left
    // over, the last group of eight and the remaining input produce
    // at least eight characters. Full stores can safely overlap.
    while tail.len() >= 40 {
        let bytes = unsafe { _mm256_loadu_si256(tail.as_ptr().cast()) };
        if _mm256_movemask_epi8(bytes) == 0 {
            break;
        }
        previous = _mm256_permute2x128_si256::<0x21>(previous, bytes);
        let back_one = _mm256_alignr_epi8::<15>(bytes, previous);
        let from_upper = _mm256_cmpeq_epi8(back_one, _mm256_set1_epi8(-61));
        let decoded = _mm256_add_epi8(bytes, _mm256_and_si256(from_upper, _mm256_set1_epi8(64)));
        let leads = _mm256_cmpeq_epi8(_mm256_and_si256(bytes, _mm256_set1_epi8(-2)), _mm256_set1_epi8(-62));
        let keep = !(_mm256_movemask_epi8(leads) as u32);
        // SAFETY: Each packing table row has 16 bytes. Recover byte
        // indices from the word shuffle by shifting each pair by nine.
        let order = |mask: u32| {
            let first = unsafe { _mm_loadu_si128(PACK[mask as u8 as usize].as_ptr().cast()) };
            let second = unsafe { _mm_loadu_si128(PACK[(mask >> 16) as u8 as usize].as_ptr().cast()) };
            _mm256_srli_epi16::<9>(_mm256_inserti128_si256::<1>(_mm256_castsi128_si256(first), second))
        };
        let indices = _mm256_add_epi8(
            _mm256_packus_epi16(order(keep), order(keep >> 8)),
            _mm256_set_epi64x(0x0808080808080808, 0, 0x0808080808080808, 0),
        );
        let packed = _mm256_shuffle_epi8(decoded, indices);
        let a = _mm256_castsi256_si128(packed);
        let b = _mm256_extracti128_si256::<1>(packed);
        debug_assert!(written + (keep & 0xffffff).count_ones() as usize + 8 <= output.len());
        unsafe {
            let dest = output.as_mut_ptr().add(written);
            _mm_storel_epi64(dest.cast(), a);
            _mm_storel_epi64(
                dest.add((keep as u8).count_ones() as usize).cast(),
                _mm_srli_si128::<8>(a),
            );
            _mm_storel_epi64(dest.add((keep as u16).count_ones() as usize).cast(), b);
            _mm_storel_epi64(
                dest.add((keep & 0xffffff).count_ones() as usize).cast(),
                _mm_srli_si128::<8>(b),
            );
        }
        written += keep.count_ones() as usize;
        previous = bytes;
        tail = &tail[32..];
    }
    (length - tail.len(), written, _mm256_extracti128_si256::<1>(previous))
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn copy_ascii(source: &[u8], output: &mut [MaybeUninit<u8>]) -> usize {
    let mut offset = 0;
    while offset < source.len() {
        let start = offset.min(source.len() - 128);
        let block = source[start..].first_chunk::<128>().unwrap();
        // SAFETY: The entire block is readable. Check the output
        // capacity before copying one unit per ASCII byte.
        unsafe {
            let [a, b, c, d] = [0, 32, 64, 96].map(|i| _mm256_loadu_si256(block.as_ptr().add(i).cast()));
            if _mm256_movemask_epi8(_mm256_or_si256(_mm256_or_si256(a, b), _mm256_or_si256(c, d))) != 0 {
                break;
            }
            assert!(start + 128 <= output.len());
            let dest = output.as_mut_ptr().add(start);
            _mm256_storeu_si256(dest.cast(), a);
            _mm256_storeu_si256(dest.add(32).cast(), b);
            _mm256_storeu_si256(dest.add(64).cast(), c);
            _mm256_storeu_si256(dest.add(96).cast(), d);
        }
        offset = start + 128;
    }
    offset
}

#[target_feature(enable = "avx2")]
#[inline]
pub(super) fn widen_ascii(source: &[u8], output: &mut [MaybeUninit<u16>]) -> usize {
    let mut offset = 0;
    let last = source.len() - 64;
    while offset < source.len() {
        let start = offset.min(last);
        let block = source[start..].first_chunk::<64>().unwrap();
        // SAFETY: The entire block is readable. Check the output
        // capacity before copying one unit per ASCII byte.
        unsafe {
            let first = _mm256_loadu_si256(block.as_ptr().cast());
            let second = _mm256_loadu_si256(block.as_ptr().add(32).cast());
            if _mm256_movemask_epi8(_mm256_or_si256(first, second)) != 0 {
                break;
            }
            assert!(start + 64 <= output.len());
            let dest = output.as_mut_ptr().add(start);
            _mm256_storeu_si256(dest.cast(), _mm256_cvtepu8_epi16(_mm256_castsi256_si128(first)));
            _mm256_storeu_si256(
                dest.add(16).cast(),
                _mm256_cvtepu8_epi16(_mm256_extracti128_si256::<1>(first)),
            );
            _mm256_storeu_si256(
                dest.add(32).cast(),
                _mm256_cvtepu8_epi16(_mm256_castsi256_si128(second)),
            );
            _mm256_storeu_si256(
                dest.add(48).cast(),
                _mm256_cvtepu8_epi16(_mm256_extracti128_si256::<1>(second)),
            );
        }
        offset = start + 64;
    }
    offset
}

/// # Safety
///
/// The output must hold the full UTF-16 encoding of the input.
/// `tail` continues a valid UTF-8 or WTF-8 string. If it begins inside
/// a sequence, `before` must end with the preceding bytes of
/// that sequence.
#[target_feature(enable = "avx2,popcnt")]
pub(super) unsafe fn decode_utf16(
    mut tail: &[u8],
    output: &mut [MaybeUninit<u16>],
    before: __m128i,
) -> (usize, usize, __m128i) {
    let mut previous = _mm256_inserti128_si256::<1>(_mm256_setzero_si256(), before);
    let mut written = 0;
    let length = tail.len();
    // SAFETY: Load 32 bytes. At least 24 input bytes remain, enough
    // for eight more units even at three bytes per unit. Full stores
    // can safely overlap. The following iteration or SSE tail handles
    // the remaining bytes and overwrites the surplus.
    while tail.len() >= 56 {
        let bytes = unsafe { _mm256_loadu_si256(tail.as_ptr().cast()) };
        if _mm256_movemask_epi8(bytes) == 0 {
            break;
        }
        previous = _mm256_permute2x128_si256::<0x21>(previous, bytes);
        let back_one = _mm256_alignr_epi8::<15>(bytes, previous);
        let non_ascii = _mm256_cmpgt_epi8(_mm256_setzero_si256(), bytes);
        let mut low_byte = _mm256_or_si256(
            _mm256_and_si256(bytes, _mm256_set1_epi8(0x3f)),
            _mm256_and_si256(_mm256_slli_epi16::<6>(back_one), _mm256_set1_epi8(-64)),
        );
        low_byte = _mm256_blendv_epi8(bytes, low_byte, non_ascii);
        let mut high_byte = _mm256_and_si256(_mm256_srli_epi16::<2>(back_one), _mm256_set1_epi8(15));
        let category = |v, mask| _mm256_cmpeq_epi8(_mm256_and_si256(v, _mm256_set1_epi8(mask)), _mm256_set1_epi8(mask));
        let discard = _mm256_or_si256(category(bytes, -64), category(back_one, -32));
        let keep = !(_mm256_movemask_epi8(discard) as u32);
        let back_two = _mm256_alignr_epi8::<14>(bytes, previous);
        let triple = category(back_two, -32);
        high_byte = _mm256_or_si256(
            high_byte,
            _mm256_and_si256(
                triple,
                _mm256_and_si256(_mm256_slli_epi16::<4>(back_two), _mm256_set1_epi8(-16)),
            ),
        );
        {
            let back_three = _mm256_alignr_epi8::<13>(bytes, previous);
            let high_surrogate = category(back_two, -16);
            let low_surrogate = category(back_three, -16);
            if _mm256_movemask_epi8(_mm256_or_si256(high_surrogate, low_surrogate)) != 0 {
                high_byte = _mm256_or_si256(
                    high_byte,
                    _mm256_and_si256(low_surrogate, _mm256_set1_epi8(0xdcu8 as i8)),
                );
                let surrogate_low_byte = _mm256_or_si256(
                    _mm256_and_si256(_mm256_srli_epi16::<4>(bytes), _mm256_set1_epi8(3)),
                    _mm256_and_si256(_mm256_slli_epi16::<2>(back_one), _mm256_set1_epi8(-4)),
                );
                low_byte = _mm256_blendv_epi8(
                    low_byte,
                    _mm256_add_epi8(surrogate_low_byte, _mm256_set1_epi8(-64)),
                    high_surrogate,
                );
                let adjustment = _mm256_cmpgt_epi8(back_one, _mm256_set1_epi8(0x8fu8 as i8));
                let value = _mm256_sub_epi8(back_two, adjustment);
                high_byte =
                    _mm256_blendv_epi8(high_byte, _mm256_add_epi8(value, _mm256_set1_epi8(-25)), high_surrogate);
            }
        }
        previous = bytes;
        high_byte = _mm256_and_si256(high_byte, non_ascii);

        // SAFETY: Each packing table row has 16 bytes.
        let compact = |data, mask: u8| {
            _mm_shuffle_epi8(data, unsafe {
                _mm_loadu_si128(PACK[usize::from(mask)].as_ptr().cast())
            })
        };
        let even = _mm256_unpacklo_epi8(low_byte, high_byte);
        let odd = _mm256_unpackhi_epi8(low_byte, high_byte);
        let a = compact(_mm256_castsi256_si128(even), keep as u8);
        let b = compact(_mm256_castsi256_si128(odd), (keep >> 8) as u8);
        let c = compact(_mm256_extracti128_si256::<1>(even), (keep >> 16) as u8);
        let d = compact(_mm256_extracti128_si256::<1>(odd), (keep >> 24) as u8);
        debug_assert!(written + (keep & 0xffffff).count_ones() as usize + 8 <= output.len());
        unsafe {
            let dest = output.as_mut_ptr().add(written);
            _mm_storeu_si128(dest.cast(), a);
            _mm_storeu_si128(dest.add((keep as u8).count_ones() as usize).cast(), b);
            _mm_storeu_si128(dest.add((keep as u16).count_ones() as usize).cast(), c);
            _mm_storeu_si128(dest.add((keep & 0xffffff).count_ones() as usize).cast(), d);
        }
        written += keep.count_ones() as usize;
        tail = &tail[32..];
    }
    (length - tail.len(), written, _mm256_extracti128_si256::<1>(previous))
}
